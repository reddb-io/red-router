//! Cursor client tools, ported from the legacy `CursorExecutor`
//! (`open-sse/executors/cursor.ts`), its built-in tool bridge
//! (`executors/cursor/builtinToolBridge.ts`) and the held-exec answers of
//! `services/cursorSessionManager.ts`.
//!
//! The client's OpenAI tools are declared to Cursor as one MCP server. Cursor
//! either calls one of them (an MCP exec, surfaced as an OpenAI tool call) or
//! reaches for one of its own built-in tools (read, write, grep, ls, fetch,
//! shell, the PI family, git diff and the native TodoWrite); a built-in
//! request is surfaced as a call of a declared client tool only when that
//! tool's schema can carry the request losslessly, and every other case keeps
//! the fail-closed rejection. Pinned by
//! `cursor_tools_oracle.json`.

use crate::cursor_proto::{self as proto, js_trim, ExecEvent, McpTool};
use crate::kiro_eventstream::JsJson;

/// Legacy `TOOL_COMMIT_DIRECTIVE`, prepended to the user text of a turn that
/// declares tools.
pub(crate) const TOOL_DIRECTIVE: &str = "You are serving an OpenAI-compatible API request and the client has provided executable tools.\nWhen a tool is needed to answer (real-time data, web/search lookups, file or project operations), you MUST issue the actual tool call. Do NOT describe what you are about to do as prose and then stop \u{2014} call the tool.\nAnswer directly only when no tool is needed.\nDo not emit duplicate tool calls: call each operation once, then continue after the tool result is returned.\nNever claim that tools are unavailable.";

const DIRECT_SHELL_TOOL_NAMES: [&str; 3] = ["bash", "shell", "run_terminal_cmd"];
const GREP_TOOL_NAMES: [&str; 4] = ["grep", "search", "ripgrep", "grep_search"];
const LS_TOOL_NAMES: [&str; 5] = ["glob", "ls", "list", "list_dir", "list_directory"];
const WRITE_TOOL_NAMES: [&str; 3] = ["write", "write_file", "create_file"];
const FETCH_TOOL_NAMES: [&str; 3] = ["webfetch", "web_fetch", "fetch"];
const READ_TOOL_NAMES: [&str; 2] = ["read", "read_file"];
const TODO_WRITE_TOOL_NAMES: [&str; 2] = ["todowrite", "todo_write"];
const BRIDGE_DESCRIPTION: &str = "Run Cursor-requested shell command";
const ROOT_SCHEMA_KEYS: [&str; 9] = [
    "$schema",
    "$id",
    "$comment",
    "title",
    "description",
    "type",
    "properties",
    "required",
    "additionalProperties",
];
const ANNOTATION_KEYS: [&str; 8] = [
    "$comment",
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
];
const NUMBER_BOUND_KEYS: [&str; 4] = ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"];
const CWD_KEYS: [&str; 4] = ["workdir", "cwd", "workingDirectory", "working_directory"];
const PATH_KEYS: [&str; 3] = ["path", "dir", "directory"];
const FILE_PATH_KEYS: [&str; 3] = ["filePath", "path", "file_path"];

/// A declared client tool: its Cursor definition and its JSON Schema.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tool {
    pub(crate) def: McpTool,
    schema: JsJson,
}

/// Legacy `openAIToolsToMcpDefs`: Chat Completions (`function`) and flat
/// Responses tool shapes; a nameless tool is dropped.
pub(crate) fn definitions(tools: Option<&JsJson>) -> Vec<Tool> {
    let Some(JsJson::Array(tools)) = tools else {
        return Vec::new();
    };
    tools
        .iter()
        .filter_map(|tool| {
            let function = tool
                .get("function")
                .filter(|value| !matches!(value, JsJson::Null));
            let member = |key: &str| {
                function
                    .and_then(|function| function.get(key))
                    .filter(|value| !matches!(value, JsJson::Null))
                    .or_else(|| tool.get(key).filter(|value| !matches!(value, JsJson::Null)))
            };
            let name = js_trim(member("name")?.as_str()?).to_owned();
            if name.is_empty() {
                return None;
            }
            let description = member("description")
                .and_then(JsJson::as_str)
                .unwrap_or_default()
                .to_owned();
            let schema = member("parameters").cloned().unwrap_or_else(|| {
                JsJson::Object(vec![
                    ("type".to_owned(), JsJson::String("object".to_owned())),
                    ("properties".to_owned(), JsJson::Object(Vec::new())),
                ])
            });
            Some(Tool {
                def: McpTool {
                    name,
                    description,
                    schema: proto::encode_value(&schema),
                },
                schema,
            })
        })
        .collect()
}

/// The Cursor definitions of tools.
pub(crate) fn defs(tools: &[Tool]) -> Vec<McpTool> {
    tools.iter().map(|tool| tool.def.clone()).collect()
}

fn forced_function(choice: Option<&JsJson>) -> Option<&str> {
    let choice = choice.filter(|choice| matches!(choice, JsJson::Object(_)))?;
    if choice.get("type").and_then(JsJson::as_str) != Some("function") {
        return None;
    }
    choice
        .get("function")
        .filter(|function| matches!(function, JsJson::Object(_)))?
        .get("name")
        .and_then(JsJson::as_str)
        .filter(|name| !name.is_empty())
}

/// Legacy `selectCursorBridgeTools`: the tools the caller's `tool_choice`
/// allows Cursor to use (`None` for none).
pub(crate) fn select(tools: &[Tool], choice: Option<&JsJson>) -> Option<Vec<Tool>> {
    match choice {
        None | Some(JsJson::Null) => return Some(tools.to_vec()),
        Some(JsJson::String(choice)) => {
            return matches!(choice.as_str(), "auto" | "required").then(|| tools.to_vec())
        }
        _ => {}
    }
    let name = forced_function(choice)?;
    Some(
        tools
            .iter()
            .filter(|tool| tool.def.name == name)
            .cloned()
            .collect(),
    )
}

/// Legacy `toolChoiceDirectiveLine`.
pub(crate) fn choice_directive(choice: Option<&JsJson>) -> String {
    if choice.and_then(JsJson::as_str) == Some("required") {
        return "\nYou MUST call at least one of the available tools now; do not answer without calling a tool.".to_owned();
    }
    match forced_function(choice) {
        Some(name) => format!("\nYou MUST call the `{name}` tool now and not any other tool."),
        None => String::new(),
    }
}

/// The client's platform, for a background shell bridged to `pty_spawn`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Platform {
    Windows,
    Posix,
}

/// Legacy `inferCursorClientPlatform`: one platform named in the system
/// messages, or none.
pub(crate) fn platform(messages: Option<&JsJson>) -> Option<Platform> {
    use std::sync::OnceLock;
    static PATTERN: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let Some(JsJson::Array(messages)) = messages else {
        return None;
    };
    let system: Vec<&JsJson> = messages
        .iter()
        .filter(|message| message.get("role").and_then(JsJson::as_str) == Some("system"))
        .collect();
    if system.is_empty() {
        return None;
    }
    let texts: Vec<String> = system
        .iter()
        .map(|message| crate::cursor::content_text(message.get("content")))
        .filter(|text| !text.is_empty())
        .collect();
    let text = if texts.is_empty() {
        String::new()
    } else {
        format!("{}\n\n", texts.join("\n\n"))
    };
    let pattern = PATTERN
        .get_or_init(|| {
            regex::Regex::new(
                r#"(?i)(?-u:\b)(?:client\s+)?(?:platform|os|operating\s+system)\s*[:=]\s*["']?(win32|windows|linux|darwin|macos|posix)(?-u:\b)"#,
            )
            .ok()
        })
        .as_ref()?;
    let mut found: Option<Platform> = None;
    for captures in pattern.captures_iter(&text) {
        let name = captures.get(1)?.as_str().to_ascii_lowercase();
        let platform = if name == "win32" || name == "windows" {
            Platform::Windows
        } else {
            Platform::Posix
        };
        if found.is_some_and(|seen| seen != platform) {
            return None;
        }
        found = Some(platform);
    }
    found
}

// ─── Schema subset ──────────────────────────────────────────────────────────

fn has_only(value: &JsJson, allowed: &[&str]) -> bool {
    match value {
        JsJson::Object(members) => members
            .iter()
            .all(|(key, _)| allowed.contains(&key.as_str())),
        _ => false,
    }
}

/// Legacy `objectSchema`.
fn object_schema(value: &JsJson) -> Option<&JsJson> {
    if !matches!(value, JsJson::Object(_))
        || value.get("type").and_then(JsJson::as_str) != Some("object")
        || !has_only(value, &ROOT_SCHEMA_KEYS)
    {
        return None;
    }
    if value
        .get("properties")
        .is_some_and(|properties| !matches!(properties, JsJson::Object(_)))
    {
        return None;
    }
    if let Some(required) = value.get("required") {
        match required {
            JsJson::Array(keys) if keys.iter().all(|key| key.as_str().is_some()) => {}
            _ => return None,
        }
    }
    if value
        .get("additionalProperties")
        .is_some_and(|flag| !matches!(flag, JsJson::Bool(_)))
    {
        return None;
    }
    Some(value)
}

fn property<'a>(schema: &'a JsJson, name: &str) -> Option<&'a JsJson> {
    schema
        .get("properties")
        .and_then(|properties| properties.get(name))
}

fn required(schema: &JsJson) -> Vec<&str> {
    match schema.get("required") {
        Some(JsJson::Array(keys)) => keys.iter().filter_map(JsJson::as_str).collect(),
        _ => Vec::new(),
    }
}

fn has_all_required(schema: &JsJson, args: &Args) -> bool {
    required(schema)
        .iter()
        .all(|key| args.0.iter().any(|(name, _)| name == key))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    String,
    Boolean,
    StringList,
    Number,
}

/// Legacy `propertySupports`.
fn supports(value: Option<&JsJson>, expected: Kind) -> bool {
    let Some(value) = value.filter(|value| matches!(value, JsJson::Object(_))) else {
        return false;
    };
    let scalar: Vec<&str> = std::iter::once("type").chain(ANNOTATION_KEYS).collect();
    let kind = value.get("type").and_then(JsJson::as_str);
    match expected {
        Kind::StringList => {
            let array: Vec<&str> = ["type", "items"]
                .into_iter()
                .chain(ANNOTATION_KEYS)
                .collect();
            let Some(items) = value.get("items") else {
                return false;
            };
            has_only(value, &array)
                && kind == Some("array")
                && has_only(items, &scalar)
                && items.get("type").and_then(JsJson::as_str) == Some("string")
        }
        Kind::Number => has_only(value, &scalar) && matches!(kind, Some("integer" | "number")),
        Kind::String => has_only(value, &scalar) && kind == Some("string"),
        Kind::Boolean => has_only(value, &scalar) && kind == Some("boolean"),
    }
}

/// Legacy `propertyAcceptsInteger`.
fn accepts_integer(property: Option<&JsJson>, value: f64) -> bool {
    let Some(property) = property else {
        return false;
    };
    let keys: Vec<&str> = std::iter::once("type")
        .chain(NUMBER_BOUND_KEYS)
        .chain(ANNOTATION_KEYS)
        .collect();
    if !has_only(property, &keys)
        || !matches!(
            property.get("type").and_then(JsJson::as_str),
            Some("integer" | "number")
        )
    {
        return false;
    }
    NUMBER_BOUND_KEYS.iter().all(|key| match property.get(key) {
        None => true,
        Some(JsJson::Number(bound)) => match *key {
            "minimum" => value >= *bound,
            "maximum" => value <= *bound,
            "exclusiveMinimum" => value > *bound,
            _ => value < *bound,
        },
        Some(_) => false,
    })
}

/// Legacy `selectProperty`.
fn select_property(schema: &JsJson, names: &[&str], expected: Kind) -> Option<String> {
    let required = required(schema);
    names
        .iter()
        .find(|name| required.contains(name) && supports(property(schema, name), expected))
        .or_else(|| {
            names
                .iter()
                .find(|name| supports(property(schema, name), expected))
        })
        .map(|name| (*name).to_owned())
}

/// Legacy `namedTools`: the tools named (case-insensitively) in that order,
/// each with its usable schema.
fn named<'a>(tools: &'a [Tool], names: &[&str]) -> Vec<(&'a str, &'a JsJson)> {
    let mut out = Vec::new();
    for name in names {
        for tool in tools {
            if tool.def.name.to_lowercase() == *name {
                if let Some(schema) = object_schema(&tool.schema) {
                    out.push((tool.def.name.as_str(), schema));
                }
            }
        }
    }
    out
}

/// Ordered tool arguments (`args[key] = value`).
#[derive(Default)]
struct Args(Vec<(String, JsJson)>);

impl Args {
    fn set(&mut self, key: &str, value: JsJson) {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some(member) => member.1 = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    fn call(self, name: &str, schema: &JsJson) -> Option<Bridge> {
        has_all_required(schema, &self).then(|| Bridge {
            name: name.to_owned(),
            arguments: JsJson::Object(self.0),
        })
    }
}

fn text(value: &str) -> JsJson {
    JsJson::String(value.to_owned())
}

/// A built-in Cursor request surfaced as a call of a declared client tool.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Bridge {
    pub(crate) name: String,
    pub(crate) arguments: JsJson,
}

// ─── Bridges ────────────────────────────────────────────────────────────────

struct Shell<'a> {
    command: &'a str,
    working_dir: &'a str,
    timeout: u64,
}

fn direct_shell(shell: &Shell, tools: &[Tool]) -> Option<Bridge> {
    for (name, schema) in named(tools, &DIRECT_SHELL_TOOL_NAMES) {
        let Some(command) = select_property(schema, &["command", "cmd"], Kind::String) else {
            continue;
        };
        let mut args = Args::default();
        args.set(&command, text(shell.command));
        if let Some(cwd) = select_property(schema, &CWD_KEYS, Kind::String) {
            if !shell.working_dir.is_empty() {
                args.set(&cwd, text(shell.working_dir));
            }
        }
        if let Some(timeout) = select_property(schema, &["timeout"], Kind::Number) {
            if shell.timeout > 0 {
                args.set(&timeout, JsJson::Number(shell.timeout as f64));
            }
        }
        if supports(property(schema, "description"), Kind::String) {
            args.set("description", text(BRIDGE_DESCRIPTION));
        }
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

fn pty_spawn(shell: &Shell, tools: &[Tool], platform: Option<Platform>) -> Option<Bridge> {
    let platform = platform?;
    for (name, schema) in named(tools, &["pty_spawn"]) {
        if !supports(property(schema, "command"), Kind::String)
            || !supports(property(schema, "args"), Kind::StringList)
            || !supports(property(schema, "description"), Kind::String)
        {
            continue;
        }
        let mut args = Args::default();
        let (command, argv): (&str, Vec<&str>) = if platform == Platform::Windows {
            (
                "powershell.exe",
                vec!["-NoProfile", "-NonInteractive", "-Command", shell.command],
            )
        } else {
            ("/bin/sh", vec!["-lc", shell.command])
        };
        args.set("command", text(command));
        args.set("args", JsJson::Array(argv.into_iter().map(text).collect()));
        args.set("description", text(BRIDGE_DESCRIPTION));
        if let Some(cwd) = select_property(schema, &CWD_KEYS, Kind::String) {
            if !shell.working_dir.is_empty() {
                args.set(&cwd, text(shell.working_dir));
            }
        }
        if supports(property(schema, "notifyOnExit"), Kind::Boolean) {
            args.set("notifyOnExit", JsJson::Bool(true));
        }
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

fn read(path: &str, offset: Option<i64>, limit: Option<u64>, tools: &[Tool]) -> Option<Bridge> {
    'tools: for (name, schema) in named(tools, &READ_TOOL_NAMES) {
        let Some(key) = select_property(schema, &FILE_PATH_KEYS, Kind::String) else {
            continue;
        };
        let mut args = Args::default();
        args.set(&key, text(path));
        for (key, value) in [
            ("offset", offset.map(|value| value as f64)),
            ("limit", limit.map(|value| value as f64)),
        ] {
            let Some(value) = value else { continue };
            if !accepts_integer(property(schema, key), value) {
                continue 'tools;
            }
            args.set(key, JsJson::Number(value));
        }
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

fn grep(pattern: &str, path: &str, glob: &str, mode: &str, tools: &[Tool]) -> Option<Bridge> {
    if !mode.is_empty() && !matches!(mode, "content" | "files_with_matches" | "count") {
        return None;
    }
    if js_trim(pattern).is_empty() {
        if js_trim(glob).is_empty() {
            return None;
        }
        for (name, schema) in named(tools, &LS_TOOL_NAMES) {
            let Some(key) = select_property(schema, &["pattern", "glob"], Kind::String) else {
                continue;
            };
            let mut args = Args::default();
            args.set(&key, text(glob));
            if let Some(key) = select_property(schema, &PATH_KEYS, Kind::String) {
                if !path.is_empty() {
                    args.set(&key, text(path));
                }
            }
            if let Some(bridge) = args.call(name, schema) {
                return Some(bridge);
            }
        }
        return None;
    }
    for (name, schema) in named(tools, &GREP_TOOL_NAMES) {
        let Some(key) = select_property(schema, &["pattern", "query", "regex"], Kind::String)
        else {
            continue;
        };
        let mut args = Args::default();
        args.set(&key, text(pattern));
        if let Some(key) = select_property(schema, &PATH_KEYS, Kind::String) {
            if !path.is_empty() {
                args.set(&key, text(path));
            }
        }
        if let Some(key) =
            select_property(schema, &["include", "glob", "filePattern"], Kind::String)
        {
            if !glob.is_empty() {
                args.set(&key, text(glob));
            }
        }
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

fn ls(path: &str, tools: &[Tool]) -> Option<Bridge> {
    if js_trim(path).is_empty() {
        return None;
    }
    for (name, schema) in named(tools, &LS_TOOL_NAMES) {
        let Some(key) = select_property(schema, &PATH_KEYS, Kind::String) else {
            continue;
        };
        let mut args = Args::default();
        args.set(&key, text(path));
        if let Some(key) = select_property(schema, &["pattern", "glob"], Kind::String) {
            args.set(&key, text("*"));
        }
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

fn write(
    path: &str,
    content: &str,
    raw_bytes: bool,
    encoding: &str,
    tools: &[Tool],
) -> Option<Bridge> {
    if js_trim(path).is_empty()
        || raw_bytes
        || (!encoding.is_empty() && !matches!(encoding.to_lowercase().as_str(), "utf8" | "utf-8"))
    {
        return None;
    }
    for (name, schema) in named(tools, &WRITE_TOOL_NAMES) {
        let path_key = select_property(schema, &FILE_PATH_KEYS, Kind::String);
        let content_key = select_property(
            schema,
            &["content", "contents", "text", "file_text"],
            Kind::String,
        );
        let (Some(path_key), Some(content_key)) = (path_key, content_key) else {
            continue;
        };
        let mut args = Args::default();
        args.set(&path_key, text(path));
        args.set(&content_key, text(content));
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

fn fetch(url: &str, tools: &[Tool]) -> Option<Bridge> {
    if js_trim(url).is_empty() {
        return None;
    }
    for (name, schema) in named(tools, &FETCH_TOOL_NAMES) {
        let Some(key) = select_property(schema, &["url", "uri", "link"], Kind::String) else {
            continue;
        };
        let mut args = Args::default();
        args.set(&key, text(url));
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

/// Legacy `bridgeCursorGitDiff`: only the plain working-tree patch has a
/// lossless client-side equivalent (`git diff HEAD --` in the request's
/// directory through a declared shell tool).
fn git_diff(event: &ExecEvent, tools: &[Tool]) -> Option<Bridge> {
    let cwd = event.string(1);
    if cwd.is_empty()
        || !event.string(2).is_empty()
        || !event.string(3).is_empty()
        || event.varint(8) != 3
        || event.len_count(5) > 0
        || [4, 7, 9, 10, 11, 12, 13]
            .iter()
            .any(|number| event.varint(*number) != 0)
        || event.has_any(&[6, 14, 15])
    {
        return None;
    }
    for (name, schema) in named(tools, &DIRECT_SHELL_TOOL_NAMES) {
        let Some(command) = select_property(schema, &["command", "cmd"], Kind::String) else {
            continue;
        };
        let Some(directory) = select_property(schema, &CWD_KEYS, Kind::String) else {
            continue;
        };
        let mut args = Args::default();
        args.set(&command, text("git diff HEAD --"));
        args.set(&directory, text(&cwd));
        if supports(property(schema, "description"), Kind::String) {
            args.set("description", text("Inspect Cursor working-tree diff"));
        }
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

/// Legacy `bridgeCursorBuiltinTool` for a shell request.
fn shell(
    shell: &Shell,
    background: bool,
    tools: &[Tool],
    platform: Option<Platform>,
) -> Option<Bridge> {
    if js_trim(shell.command).is_empty() {
        return None;
    }
    if background {
        return pty_spawn(shell, tools, platform);
    }
    direct_shell(shell, tools).or_else(|| pty_spawn(shell, tools, platform))
}

/// Legacy `bridgeCursorPiTool`.
fn pi(event: &ExecEvent, tools: &[Tool]) -> Option<Bridge> {
    let path = event.string(1);
    match event.kind {
        "exec_pi_read" => {
            if js_trim(&path).is_empty() {
                return None;
            }
            'tools: for (name, schema) in named(tools, &READ_TOOL_NAMES) {
                let Some(key) = select_property(schema, &FILE_PATH_KEYS, Kind::String) else {
                    continue;
                };
                let mut args = Args::default();
                args.set(&key, text(&path));
                for (key, number) in [("offset", 2), ("limit", 3)] {
                    let value = event.varint(number);
                    if value == 0 {
                        continue;
                    }
                    if !supports(property(schema, key), Kind::Number) {
                        continue 'tools;
                    }
                    args.set(key, JsJson::Number(value as f64));
                }
                if let Some(bridge) = args.call(name, schema) {
                    return Some(bridge);
                }
            }
            None
        }
        "exec_pi_bash" => {
            let timeout = event.varint(2);
            let command = event.string(1);
            let bridge = shell(
                &Shell {
                    command: &command,
                    working_dir: "",
                    timeout,
                },
                false,
                tools,
                None,
            )?;
            let mapped = matches!(&bridge.arguments, JsJson::Object(_))
                && bridge.arguments.get("timeout").is_some();
            (timeout == 0 || mapped).then_some(bridge)
        }
        "exec_pi_edit" => {
            let edits = event.pi_edits();
            if js_trim(&path).is_empty() || edits.len() != 1 || edits[0].0.is_empty() {
                return None;
            }
            for (name, schema) in named(tools, &["edit"]) {
                let path_key = select_property(schema, &["filePath", "path"], Kind::String);
                let old_key = select_property(schema, &["oldString", "old_text"], Kind::String);
                let new_key = select_property(schema, &["newString", "new_text"], Kind::String);
                let (Some(path_key), Some(old_key), Some(new_key)) = (path_key, old_key, new_key)
                else {
                    continue;
                };
                let mut args = Args::default();
                args.set(&path_key, text(&path));
                args.set(&old_key, text(&edits[0].0));
                args.set(&new_key, text(&edits[0].1));
                if let Some(bridge) = args.call(name, schema) {
                    return Some(bridge);
                }
            }
            None
        }
        "exec_pi_write" => write(&path, &event.string(2), false, "", tools),
        "exec_pi_grep" => {
            if (4..=7).any(|number| event.varint(number) != 0) {
                return None;
            }
            let glob = event.string(3);
            let bridge = grep(&path, &event.string(2), &glob, "content", tools);
            if !glob.is_empty() {
                let carried = bridge.as_ref().is_some_and(|bridge| {
                    ["include", "glob", "filePattern"].iter().any(|key| {
                        bridge.arguments.get(key).and_then(JsJson::as_str) == Some(glob.as_str())
                    })
                });
                if !carried {
                    return None;
                }
            }
            bridge
        }
        "exec_pi_find" => {
            if event.varint(3) != 0 {
                return None;
            }
            grep("", &event.string(2), &path, "", tools)
        }
        "exec_pi_ls" => {
            if event.varint(2) != 0 {
                return None;
            }
            ls(if path.is_empty() { "." } else { &path }, tools)
        }
        _ => None,
    }
}

/// Legacy `bridgeCursorBuiltinTool` / `bridgeCursorPiTool`: the declared
/// client tool call that carries a built-in request, if any.
pub(crate) fn bridge(
    event: &ExecEvent,
    tools: &[Tool],
    platform: Option<Platform>,
) -> Option<Bridge> {
    match event.kind {
        "exec_read" => {
            let (offset, limit) = event.read_range();
            read(&event.string(1), offset, limit, tools)
        }
        "exec_grep" => grep(
            &event.string(1),
            &event.string(2),
            &event.string(3),
            &event.string(4),
            tools,
        ),
        "exec_ls" => ls(&event.string(1), tools),
        "exec_write" => {
            let (raw_bytes, _) = event.write_flags();
            write(
                &event.string(1),
                &event.string(2),
                raw_bytes,
                &event.string(6),
                tools,
            )
        }
        "exec_fetch" => fetch(&event.string(1), tools),
        "exec_shell" | "exec_shell_stream" | "exec_mini_swe_bash" | "exec_bg_shell" => {
            let (timeout, background) = event.shell_flags();
            let (command, working_dir) = (event.string(1), event.string(2));
            shell(
                &Shell {
                    command: &command,
                    working_dir: &working_dir,
                    timeout,
                },
                event.kind == "exec_bg_shell" || background,
                tools,
                platform,
            )
        }
        kind if kind.starts_with("exec_pi_") => pi(event, tools),
        "exec_git_diff" => git_diff(event, tools),
        _ => None,
    }
}

// ─── Native todo-write ──────────────────────────────────────────────────────

/// The latest structured TodoWrite list of the history: each item's content
/// and priority.
pub(crate) type TodoHistory = Vec<(String, Option<String>)>;

/// Legacy `extractLatestTodoHistory`: the priorities of the latest
/// structured TodoWrite call in the OpenAI history (Cursor's native items have
/// none). A malformed call on the way stops the search.
pub(crate) fn todo_history(messages: Option<&JsJson>) -> Option<TodoHistory> {
    let Some(JsJson::Array(messages)) = messages else {
        return None;
    };
    for message in messages.iter().rev() {
        if message.get("role").and_then(JsJson::as_str) != Some("assistant") {
            continue;
        }
        let Some(JsJson::Array(calls)) = message.get("tool_calls") else {
            continue;
        };
        for call in calls.iter().rev() {
            let function = call
                .get("function")
                .filter(|function| matches!(function, JsJson::Object(_)))?;
            let name = function
                .get("name")
                .and_then(JsJson::as_str)
                .filter(|name| !name.is_empty())?;
            let arguments = function.get("arguments").and_then(JsJson::as_str)?;
            if !TODO_WRITE_TOOL_NAMES.contains(&name.to_lowercase().as_str()) {
                continue;
            }
            let parsed: JsJson = serde_json::from_str(arguments).ok()?;
            let Some(JsJson::Array(todos)) = parsed.get("todos") else {
                return None;
            };
            let mut out: TodoHistory = Vec::new();
            for todo in todos {
                let content = todo
                    .get("content")
                    .and_then(JsJson::as_str)
                    .filter(|content| !content.is_empty())?;
                if out.iter().any(|(seen, _)| seen == content) {
                    return None;
                }
                let priority = match todo.get("priority") {
                    None => None,
                    Some(JsJson::String(priority)) if !priority.is_empty() => {
                        Some(priority.clone())
                    }
                    Some(_) => return None,
                };
                out.push((content.to_owned(), priority));
            }
            return Some(out);
        }
    }
    None
}

/// Legacy `propertyAcceptsString`: a plain string property, or a string
/// enum that lists the value.
fn accepts_string(property: Option<&JsJson>, value: &str) -> bool {
    let Some(property) = property.filter(|property| matches!(property, JsJson::Object(_))) else {
        return false;
    };
    let keys: Vec<&str> = ["type", "enum"]
        .into_iter()
        .chain(ANNOTATION_KEYS)
        .collect();
    if !has_only(property, &keys) || property.get("type").and_then(JsJson::as_str) != Some("string")
    {
        return false;
    }
    match property.get("enum") {
        None => true,
        Some(JsJson::Array(entries)) => {
            entries.iter().all(|entry| entry.as_str().is_some())
                && entries.iter().any(|entry| entry.as_str() == Some(value))
        }
        Some(_) => false,
    }
}

/// Legacy `bridgeCursorNativeTodoWrite`: Cursor's native TodoWrite as a
/// declared TodoWrite call. A merge is bridged only when its contents are
/// exactly the history's (a provable complete replacement).
pub(crate) fn todo_write(
    todo: &proto::TodoWrite,
    tools: &[Tool],
    history: Option<&TodoHistory>,
) -> Option<Bridge> {
    let mut contents: Vec<&str> = Vec::new();
    for (content, _) in &todo.todos {
        if contents.contains(&content.as_str()) {
            return None;
        }
        contents.push(content.as_str());
    }
    let mut known: Vec<(&str, Option<&str>)> = Vec::new();
    for (content, priority) in history.into_iter().flatten() {
        if known.iter().any(|(seen, _)| seen == content) {
            return None;
        }
        known.push((content.as_str(), priority.as_deref()));
    }
    if todo.merge
        && (history.is_none()
            || known.len() != contents.len()
            || contents
                .iter()
                .any(|content| !known.iter().any(|(seen, _)| seen == content)))
    {
        return None;
    }
    let array: Vec<&str> = ["type", "items"]
        .into_iter()
        .chain(ANNOTATION_KEYS)
        .collect();
    'tools: for (name, schema) in named(tools, &TODO_WRITE_TOOL_NAMES) {
        let Some(todos) = property(schema, "todos").filter(|todos| {
            matches!(todos, JsJson::Object(_))
                && has_only(todos, &array)
                && todos.get("type").and_then(JsJson::as_str) == Some("array")
                && matches!(todos.get("items"), Some(JsJson::Object(_)))
        }) else {
            continue;
        };
        let Some(item) = todos.get("items").and_then(object_schema) else {
            continue;
        };
        let content_property = property(item, "content");
        let status_property = property(item, "status");
        if !matches!(content_property, Some(JsJson::Object(_)))
            || !matches!(status_property, Some(JsJson::Object(_)))
        {
            continue;
        }
        let mut bridged = Vec::new();
        for (content, status) in &todo.todos {
            if !accepts_string(content_property, content)
                || !accepts_string(status_property, status)
            {
                continue 'tools;
            }
            let mut args = Args::default();
            args.set("content", text(content));
            args.set("status", text(status));
            let priority = known
                .iter()
                .find(|(seen, _)| seen == content)
                .and_then(|(_, priority)| *priority)
                .filter(|priority| !priority.is_empty());
            if let Some(priority) = priority {
                if accepts_string(property(item, "priority"), priority) {
                    args.set("priority", text(priority));
                }
            }
            if !has_all_required(item, &args) {
                continue 'tools;
            }
            bridged.push(JsJson::Object(args.0));
        }
        let mut args = Args::default();
        args.set("todos", JsJson::Array(bridged));
        if let Some(bridge) = args.call(name, schema) {
            return Some(bridge);
        }
    }
    None
}

// ─── Held execs ─────────────────────────────────────────────────────────────

/// A bridged built-in exec kept open for the client's result (legacy
/// `pendingBuiltinExecs`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Held {
    kind: &'static str,
    id: u64,
    exec_id: String,
    path: String,
    command: String,
    working_dir: String,
    file_text: String,
    content_after: bool,
    pattern: String,
    output_mode: String,
    url: String,
}

impl Held {
    /// Legacy `heldExecKind`: the bridged execs that can be answered with the
    /// client's result (a background shell cannot, and resumes cold).
    pub(crate) fn of(event: &ExecEvent) -> Option<Self> {
        let kind = match event.kind {
            "exec_read" | "exec_write" | "exec_grep" | "exec_ls" | "exec_fetch" | "exec_shell"
            | "exec_shell_stream" | "exec_mini_swe_bash" | "exec_git_diff" => event.kind,
            kind if kind.starts_with("exec_pi_") => kind,
            _ => return None,
        };
        let pi = kind.starts_with("exec_pi_");
        let field = |number: u64, kinds: &[&str]| {
            if pi || !kinds.contains(&kind) {
                String::new()
            } else {
                event.string(number)
            }
        };
        let shells = ["exec_shell", "exec_shell_stream", "exec_mini_swe_bash"];
        Some(Held {
            kind,
            id: event.id,
            exec_id: event.exec_id.clone(),
            path: if kind == "exec_grep" {
                event.string(2)
            } else {
                field(1, &["exec_read", "exec_write", "exec_ls"])
            },
            command: field(1, &shells),
            working_dir: field(2, &shells),
            file_text: field(2, &["exec_write"]),
            content_after: kind == "exec_write" && event.write_flags().1,
            pattern: field(1, &["exec_grep"]),
            output_mode: field(4, &["exec_grep"]),
            url: field(1, &["exec_fetch"]),
        })
    }

    /// The frames that answer the exec with the client's tool output (legacy
    /// `CursorSessionManager.sendToolResult`).
    pub(crate) fn answer(&self, output: &str) -> Vec<u8> {
        let (id, exec_id) = (self.id, self.exec_id.as_str());
        match self.kind {
            kind if kind.starts_with("exec_pi_") => {
                proto::pi_result(kind, id, exec_id, output, false)
            }
            "exec_fetch" => proto::fetch_success(id, exec_id, &self.url, output),
            "exec_git_diff" => proto::git_diff_result(id, exec_id, output),
            "exec_grep" => proto::grep_success(
                id,
                exec_id,
                &self.pattern,
                &self.path,
                output,
                &self.output_mode,
            ),
            "exec_ls" => proto::ls_success(id, exec_id, &self.path, output),
            "exec_read" if proto::looks_like_file_not_found(output) => {
                proto::read_not_found(id, exec_id, &self.path)
            }
            "exec_read" => proto::read_success(id, exec_id, &self.path, output),
            "exec_write" => {
                let head: String = proto::js_trim_start(output).chars().take(6).collect();
                if head.to_lowercase() == "error:" {
                    proto::write_error(id, exec_id, &self.path)
                } else {
                    proto::write_success(
                        id,
                        exec_id,
                        &self.path,
                        &self.file_text,
                        self.content_after,
                    )
                }
            }
            "exec_shell_stream" => {
                proto::shell_stream_result(id, exec_id, output, &self.working_dir)
            }
            kind => proto::shell_success(
                id,
                exec_id,
                &self.command,
                &self.working_dir,
                output,
                if kind == "exec_mini_swe_bash" { 55 } else { 2 },
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The oracle, read as JsJson so object member order is kept.
    fn oracle() -> JsJson {
        serde_json::from_str(include_str!("cursor_tools_oracle.json")).unwrap()
    }

    fn items<'a>(value: &'a JsJson, key: &str) -> &'a [JsJson] {
        match value.get(key) {
            Some(JsJson::Array(items)) => items,
            _ => panic!("{key} is not an array"),
        }
    }

    fn str_of<'a>(value: &'a JsJson, key: &str) -> &'a str {
        value.get(key).and_then(JsJson::as_str).unwrap_or_default()
    }

    fn unhex(value: &JsJson, key: &str) -> Vec<u8> {
        hex::decode(str_of(value, key)).unwrap()
    }

    fn platform_of(value: &JsJson) -> Option<Platform> {
        match value.get("platform").and_then(JsJson::as_str) {
            Some("windows") => Some(Platform::Windows),
            Some("posix") => Some(Platform::Posix),
            _ => None,
        }
    }

    fn tool_sets(oracle: &JsJson) -> Vec<(String, Vec<Tool>)> {
        items(oracle, "tools")
            .iter()
            .map(|set| {
                (
                    str_of(set, "name").to_owned(),
                    definitions(set.get("tools")),
                )
            })
            .collect()
    }

    /// An exec request with id `id`, no exec id and an empty variant `field`.
    fn exec(id: u64, field: u64) -> ExecEvent {
        proto::decode_exec(&proto::message(
            2,
            &[proto::uint_field(1, id), proto::message(field, &[])],
        ))
        .unwrap()
        .unwrap()
    }

    #[test]
    fn values_and_tool_definitions_match_the_legacy() {
        let oracle = oracle();
        for case in items(&oracle, "values") {
            assert_eq!(
                hex::encode(proto::encode_value(case.get("value").unwrap())),
                str_of(case, "encoded"),
                "{}",
                case.stringify()
            );
        }
        for set in items(&oracle, "tools") {
            let tools = definitions(set.get("tools"));
            let expected = items(set, "defs");
            assert_eq!(tools.len(), expected.len(), "{}", set.stringify());
            for (tool, def) in tools.iter().zip(expected) {
                assert_eq!(tool.def.name, str_of(def, "name"));
                assert_eq!(tool.def.description, str_of(def, "description"));
                assert_eq!(hex::encode(&tool.def.schema), str_of(def, "schema"));
            }
            let defs = defs(&tools);
            let frame = proto::run_request(
                "composer-2.5",
                None,
                "go",
                "11111111-2222-4333-8444-555555555555",
                "66666666-7777-4888-9999-000000000000",
                &defs,
                &[],
            );
            assert_eq!(hex::encode(frame), str_of(set, "request"));
            assert_eq!(
                hex::encode(exec(4, 10).request_context_answer(&defs)),
                str_of(set, "requestContext")
            );
            assert_eq!(
                hex::encode(exec(5, 36).mcp_state_answer("omniroute", &defs)),
                str_of(set, "mcpState")
            );
        }
    }

    #[test]
    fn tool_choice_and_platform_match_the_legacy() {
        let oracle = oracle();
        assert_eq!(str_of(&oracle, "directive"), TOOL_DIRECTIVE);
        let sets = tool_sets(&oracle);
        let weather = &sets.iter().find(|(name, _)| name == "weather").unwrap().1;
        for case in items(&oracle, "toolChoice") {
            let choice = case
                .get("choice")
                .filter(|choice| choice.as_str() != Some("__undefined__"));
            assert_eq!(
                choice_directive(choice),
                str_of(case, "directive"),
                "{}",
                case.stringify()
            );
            let selected = select(weather, choice).map(|tools| {
                JsJson::Array(
                    tools
                        .iter()
                        .map(|tool| JsJson::String(tool.def.name.clone()))
                        .collect(),
                )
            });
            assert_eq!(
                selected.unwrap_or(JsJson::Null),
                *case.get("selected").unwrap(),
                "{}",
                case.stringify()
            );
        }
        for case in items(&oracle, "platforms") {
            assert_eq!(
                platform(case.get("messages")),
                platform_of(case),
                "{}",
                case.stringify()
            );
        }
    }

    #[test]
    fn built_in_requests_bridge_like_the_legacy() {
        let oracle = oracle();
        let sets = tool_sets(&oracle);
        for case in items(&oracle, "bridges") {
            let event = proto::decode_exec(&unhex(case, "payload"))
                .unwrap()
                .unwrap();
            assert_eq!(event.kind, str_of(case, "kind"));
            let tools = &sets
                .iter()
                .find(|(name, _)| name == str_of(case, "set"))
                .unwrap()
                .1;
            let expected = case.get("bridge").unwrap();
            match bridge(&event, tools, platform_of(case)) {
                None => assert_eq!(expected, &JsJson::Null, "{}", case.stringify()),
                Some(bridge) => {
                    assert_eq!(
                        bridge.name,
                        str_of(expected, "toolName"),
                        "{}",
                        case.stringify()
                    );
                    // The arguments keep the legacy member order.
                    assert_eq!(
                        bridge.arguments.stringify(),
                        expected.get("arguments").unwrap().stringify(),
                        "{}",
                        case.stringify()
                    );
                }
            }
        }
    }

    #[test]
    fn held_execs_are_answered_like_the_legacy() {
        let oracle = oracle();
        for case in items(&oracle, "held") {
            let args = items(case, "args");
            let arg = |index: usize| args[index].as_str().unwrap_or_default();
            let flag = |index: usize| args[index] == JsJson::Bool(true);
            let frame = match str_of(case, "name") {
                "read" => proto::read_success(3, "e", arg(0), arg(1)),
                "read_not_found" => proto::read_not_found(3, "e", arg(0)),
                "write" => proto::write_success(3, "e", arg(0), arg(1), flag(2)),
                "write_error" => proto::write_error(3, "e", arg(0)),
                "grep" => proto::grep_success(3, "e", arg(0), arg(1), arg(2), arg(3)),
                "ls" => proto::ls_success(3, "e", arg(0), arg(1)),
                "shell" => proto::shell_success(3, "e", arg(0), arg(1), arg(2), 2),
                "mini_swe_bash" => proto::shell_success(3, "e", arg(0), arg(1), arg(2), 55),
                "shell_stream" => proto::shell_stream_result(3, "e", arg(0), arg(1)),
                "fetch" => proto::fetch_success(3, "e", arg(0), arg(1)),
                "mcp" => proto::mcp_result(3, "e", arg(0), flag(1)),
                "pi" => proto::pi_result(arg(0), 3, "e", arg(1), flag(2)),
                other => panic!("unknown case {other}"),
            };
            assert_eq!(
                hex::encode(frame),
                str_of(case, "frame"),
                "{}",
                case.stringify()
            );
        }
        for case in items(&oracle, "looksNotFound") {
            assert_eq!(
                proto::looks_like_file_not_found(str_of(case, "text")),
                case.get("notFound") == Some(&JsJson::Bool(true)),
                "{}",
                case.stringify()
            );
        }
    }

    #[test]
    fn git_diff_requests_bridge_and_answer_like_the_legacy() {
        let oracle = oracle();
        let sets = tool_sets(&oracle);
        for case in items(&oracle, "gitDiffBridges") {
            let event = proto::decode_exec(&unhex(case, "payload"))
                .unwrap()
                .unwrap();
            assert_eq!(event.kind, str_of(case, "kind"));
            let tools = &sets
                .iter()
                .find(|(name, _)| name == str_of(case, "set"))
                .unwrap()
                .1;
            let expected = case.get("bridge").unwrap();
            match bridge(&event, tools, None) {
                None => assert_eq!(expected, &JsJson::Null, "{}", case.stringify()),
                Some(bridge) => {
                    assert_eq!(bridge.name, str_of(expected, "toolName"));
                    assert_eq!(
                        bridge.arguments.stringify(),
                        expected.get("arguments").unwrap().stringify(),
                        "{}",
                        case.stringify()
                    );
                    // The bridged request is held for the client's output.
                    let held = Held::of(&event).unwrap();
                    assert_eq!(
                        held.answer("(no output)"),
                        proto::git_diff_result(event.id, &event.exec_id, "(no output)")
                    );
                }
            }
        }
        for case in items(&oracle, "gitDiffResults") {
            assert_eq!(
                hex::encode(proto::git_diff_result(3, "e", str_of(case, "output"))),
                str_of(case, "frame"),
                "{}",
                case.stringify()
            );
        }
    }

    fn history_of(value: &JsJson) -> Option<TodoHistory> {
        match value {
            JsJson::Array(items) => Some(
                items
                    .iter()
                    .map(|item| {
                        (
                            str_of(item, "content").to_owned(),
                            item.get("priority")
                                .and_then(JsJson::as_str)
                                .map(str::to_owned),
                        )
                    })
                    .collect(),
            ),
            _ => None,
        }
    }

    #[test]
    fn native_todo_writes_bridge_like_the_legacy() {
        let oracle = oracle();
        let sets: Vec<(String, Vec<Tool>)> = match oracle.get("todoSets") {
            Some(JsJson::Object(sets)) => sets
                .iter()
                .map(|(name, tools)| (name.clone(), definitions(Some(tools))))
                .collect(),
            _ => panic!("todoSets is not an object"),
        };
        let histories: Vec<Option<TodoHistory>> = [
            JsJson::Null,
            serde_json::from_str(r#"[{"content":"Write tests","priority":"high"},{"content":"Ship","priority":"low"}]"#).unwrap(),
            serde_json::from_str(r#"[{"content":"Write tests","priority":"urgent"}]"#).unwrap(),
            serde_json::from_str(r#"[{"content":"Write tests"},{"content":"Ship","priority":"medium"},{"content":"Other","priority":"high"}]"#).unwrap(),
            JsJson::Array(Vec::new()),
        ]
        .iter()
        .map(history_of)
        .collect();
        for case in items(&oracle, "todos") {
            let deltas = proto::decode_updates(&unhex(case, "payload")).unwrap();
            let kinds: Vec<JsJson> = deltas
                .iter()
                .map(|delta| {
                    JsJson::String(
                        match delta {
                            proto::Delta::TodoWrite(_) => "native_todo_write",
                            proto::Delta::ToolCallCompleted => "tool_call_completed",
                            other => panic!("unexpected {other:?}"),
                        }
                        .to_owned(),
                    )
                })
                .collect();
            assert_eq!(
                &JsJson::Array(kinds),
                case.get("kinds").unwrap(),
                "{}",
                case.stringify()
            );
            let todo = deltas.iter().find_map(|delta| match delta {
                proto::Delta::TodoWrite(todo) => Some(todo),
                _ => None,
            });
            let expected = case.get("todo").unwrap();
            let Some(todo) = todo else {
                assert_eq!(expected, &JsJson::Null, "{}", case.stringify());
                continue;
            };
            assert_eq!(todo.id, str_of(expected, "toolCallId"));
            assert_eq!(JsJson::Bool(todo.merge), *expected.get("merge").unwrap());
            let todos: Vec<(String, String)> = items(expected, "todos")
                .iter()
                .map(|item| {
                    (
                        str_of(item, "content").to_owned(),
                        str_of(item, "status").to_owned(),
                    )
                })
                .collect();
            assert_eq!(
                todo.todos
                    .iter()
                    .map(|(content, status)| (content.clone(), (*status).to_owned()))
                    .collect::<Vec<_>>(),
                todos
            );
            for bridged in items(case, "bridges") {
                let tools = &sets
                    .iter()
                    .find(|(name, _)| name == str_of(bridged, "set"))
                    .unwrap()
                    .1;
                let index = bridged.get("history").and_then(JsJson::as_f64).unwrap() as usize;
                let expected = bridged.get("bridge").unwrap();
                match todo_write(todo, tools, histories[index].as_ref()) {
                    None => assert_eq!(expected, &JsJson::Null, "{}", bridged.stringify()),
                    Some(bridge) => {
                        assert_eq!(bridge.name, str_of(expected, "toolName"));
                        assert_eq!(
                            bridge.arguments.stringify(),
                            expected.get("arguments").unwrap().stringify(),
                            "{}",
                            bridged.stringify()
                        );
                    }
                }
            }
        }
        for case in items(&oracle, "todoHistoryCases") {
            assert_eq!(
                todo_history(case.get("messages")),
                history_of(case.get("history").unwrap()),
                "{}",
                case.stringify()
            );
        }
    }

    #[test]
    fn a_held_exec_answers_with_the_client_output() {
        let read = proto::decode_exec(&proto::message(
            2,
            &[
                proto::uint_field(1, 9),
                proto::string_field(15, "x"),
                proto::message(7, &[proto::string_field(1, "a.ts")]),
            ],
        ))
        .unwrap()
        .unwrap();
        let held = Held::of(&read).unwrap();
        assert_eq!(
            held.answer("body"),
            proto::read_success(9, "x", "a.ts", "body")
        );
        assert_eq!(
            held.answer("ENOENT: missing"),
            proto::read_not_found(9, "x", "a.ts")
        );
        let write = proto::decode_exec(&proto::message(
            2,
            &[
                proto::uint_field(1, 2),
                proto::message(
                    3,
                    &[
                        proto::string_field(1, "w.txt"),
                        proto::string_field(2, "text"),
                        proto::uint_field(4, 1),
                    ],
                ),
            ],
        ))
        .unwrap()
        .unwrap();
        let held = Held::of(&write).unwrap();
        assert_eq!(
            held.answer("ok"),
            proto::write_success(2, "", "w.txt", "text", true)
        );
        assert_eq!(
            held.answer("  ERROR: denied"),
            proto::write_error(2, "", "w.txt")
        );
        let background = proto::decode_exec(&proto::message(
            2,
            &[proto::message(16, &[proto::string_field(1, "serve")])],
        ))
        .unwrap()
        .unwrap();
        assert!(Held::of(&background).is_none());
    }
}
