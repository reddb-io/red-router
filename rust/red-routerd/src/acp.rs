//! The ACP (Agent Client Protocol) CLI agent registry of the legacy
//! `src/lib/acp/registry.ts`: the built-in agent definitions, the operator's
//! custom agents (legacy `customAgents` setting, the `acp_custom_agents`
//! global setting here) and the version probe that detects which agents are
//! installed, pinned to `acp_oracle.json`. The detection and the routes live
//! in `control_plane/acp_agents.rs`.
//!
//! A probe runs the agent's version command directly (never through a
//! shell). A custom agent's command must name the agent's own binary with at
//! most one version flag, so a registered interpreter cannot smuggle an
//! evaluated argument. The legacy session spawner (`src/lib/acp/manager.ts`)
//! had no caller and is not ported.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One agent definition (legacy `CliAgentInfo` without the detection).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentDef {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) binary: String,
    pub(crate) version_command: String,
    pub(crate) provider_alias: String,
    pub(crate) spawn_args: Vec<String>,
    pub(crate) protocol: String,
}

/// Legacy `AGENT_DEFINITIONS`: id, name, binary, version command, provider
/// alias and spawn arguments (every built-in speaks stdio).
struct Builtin {
    id: &'static str,
    name: &'static str,
    binary: &'static str,
    version_command: &'static str,
    provider_alias: &'static str,
    spawn_args: &'static [&'static str],
}

const BUILT_IN: &[Builtin] = &[
    Builtin {
        id: "codex",
        name: "OpenAI Codex CLI",
        binary: "codex",
        version_command: "codex --version",
        provider_alias: "codex",
        spawn_args: &["--quiet"],
    },
    Builtin {
        id: "claude",
        name: "Claude Code CLI",
        binary: "claude",
        version_command: "claude --version",
        provider_alias: "claude",
        spawn_args: &["--print", "--output-format", "json"],
    },
    Builtin {
        id: "gemini",
        name: "Google Gemini CLI",
        binary: "gemini",
        version_command: "gemini --version",
        provider_alias: "gemini",
        spawn_args: &[],
    },
    Builtin {
        id: "goose",
        name: "Goose CLI",
        binary: "goose",
        version_command: "goose --version",
        provider_alias: "goose",
        spawn_args: &[],
    },
    Builtin {
        id: "openclaw",
        name: "OpenClaw",
        binary: "openclaw",
        version_command: "openclaw --version",
        provider_alias: "openclaw",
        spawn_args: &[],
    },
    Builtin {
        id: "aider",
        name: "Aider",
        binary: "aider",
        version_command: "aider --version",
        provider_alias: "aider",
        spawn_args: &["--no-auto-commits"],
    },
    Builtin {
        id: "zcode",
        name: "ZCode (GLM Coding Plan)",
        binary: "zcode",
        version_command: "zcode --version",
        provider_alias: "zcode",
        spawn_args: &["app-server"],
    },
    Builtin {
        id: "opencode",
        name: "OpenCode",
        binary: "opencode",
        version_command: "opencode --version",
        provider_alias: "opencode",
        spawn_args: &[],
    },
    Builtin {
        id: "cline",
        name: "Cline",
        binary: "cline",
        version_command: "cline --version",
        provider_alias: "cline",
        spawn_args: &[],
    },
    Builtin {
        id: "qwen",
        name: "Qwen Code",
        binary: "qwen",
        version_command: "qwen --version",
        provider_alias: "qwen-code",
        spawn_args: &["--acp"],
    },
    Builtin {
        id: "forge",
        name: "ForgeCode",
        binary: "forge",
        version_command: "forge --version",
        provider_alias: "forge",
        spawn_args: &[],
    },
    Builtin {
        id: "amazon-q",
        name: "Amazon Q Developer",
        binary: "q",
        version_command: "q --version",
        provider_alias: "amazon-q",
        spawn_args: &[],
    },
    Builtin {
        id: "interpreter",
        name: "Open Interpreter",
        binary: "interpreter",
        version_command: "interpreter --version",
        provider_alias: "interpreter",
        spawn_args: &[],
    },
    Builtin {
        id: "cursor-cli",
        name: "Cursor CLI",
        binary: "cursor",
        version_command: "cursor --version",
        provider_alias: "cursor",
        spawn_args: &[],
    },
    Builtin {
        id: "warp",
        name: "Warp AI",
        binary: "warp",
        version_command: "warp --version",
        provider_alias: "warp",
        spawn_args: &[],
    },
];

/// The built-in agents, in registry order.
pub(crate) fn built_in() -> Vec<AgentDef> {
    BUILT_IN
        .iter()
        .map(|agent| AgentDef {
            id: agent.id.to_owned(),
            name: agent.name.to_owned(),
            binary: agent.binary.to_owned(),
            version_command: agent.version_command.to_owned(),
            provider_alias: agent.provider_alias.to_owned(),
            spawn_args: agent
                .spawn_args
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect(),
            protocol: "stdio".to_owned(),
        })
        .collect()
}

/// JavaScript `/\s/`.
fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// Legacy `tokenizeVersionCommand`: shell-like words without shell
/// operators; `None` for an empty or unsafe command.
pub(crate) fn tokenize(command: &str) -> Option<Vec<String>> {
    if command.is_empty()
        || command
            .chars()
            .any(|c| matches!(c, ';' | '&' | '|' | '<' | '>' | '`' | '$' | '\r' | '\n'))
    {
        return None;
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(open) = quote {
            if c == open {
                quote = None;
            } else {
                current.push(c);
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            continue;
        }
        if js_space(c) {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        if c == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
                continue;
            }
        }
        current.push(c);
    }
    if quote.is_some() {
        return None;
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    (!tokens.is_empty()).then_some(tokens)
}

/// Node `path.posix.normalize`.
fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.last().is_some_and(|last| *last != "..") {
                    segments.pop();
                } else if !absolute {
                    segments.push("..");
                }
            }
            other => segments.push(other),
        }
    }
    let mut joined = segments.join("/");
    if joined.is_empty() && !absolute {
        joined.push('.');
    }
    if !joined.is_empty() && trailing {
        joined.push('/');
    }
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Node `path.posix.basename`.
fn posix_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or("")
}

/// Legacy `normalizeCommandToken`.
fn command_token(command: &str) -> String {
    posix_normalize(command).replace('\\', "/").to_lowercase()
}

/// Legacy `SAFE_VERSION_PROBE_ARG`.
fn version_flag(arg: &str) -> bool {
    matches!(
        arg,
        "-v" | "-V" | "--version" | "-version" | "version" | "--ver"
    )
}

/// Legacy `resolveVersionProbe`: the program and arguments a version
/// command runs. `strict` (custom agents) requires the agent's own binary
/// and at most one version flag.
pub(crate) fn resolve_probe(
    binary: &str,
    version_command: &str,
    strict: bool,
) -> Option<(String, Vec<String>)> {
    let mut tokens = tokenize(version_command)?.into_iter();
    let command = tokens.next().filter(|command| !command.is_empty())?;
    let args: Vec<String> = tokens.collect();
    if strict {
        let normalized = command_token(&command);
        if normalized != command_token(binary)
            && normalized != command_token(posix_basename(binary))
        {
            return None;
        }
        if args.len() > 1 || args.first().is_some_and(|arg| !version_flag(arg)) {
            return None;
        }
    }
    Some((command, args))
}

/// Legacy `detectAgent` version extraction: the first `x.y.z[-tag]` of the
/// trimmed output, else its first line.
pub(crate) fn parse_version(output: &str) -> String {
    static VERSION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"([0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9_]+)?)").expect("version pattern")
    });
    let trimmed = output.trim();
    match VERSION.find(trimmed) {
        Some(found) => found.as_str().to_owned(),
        None => trimmed.split('\n').next().unwrap_or("").to_owned(),
    }
}

/// The custom agent id the legacy route stores
/// (`id.toLowerCase().replace(/[^a-z0-9-]/g, "-")`).
pub(crate) fn normalize_id(id: &str) -> String {
    id.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// The most custom agents the setting holds.
const MAX_CUSTOM_AGENTS: usize = 64;

fn within(text: &str, max: usize) -> bool {
    text.encode_utf16().count() <= max && !text.contains('\0')
}

impl AgentDef {
    /// Legacy `customAgents` schema plus what the add route enforced: a
    /// normalized id, the required fields and a strict version probe.
    pub(crate) fn validate_custom(&self) -> Result<(), &'static str> {
        if self.id.is_empty() || self.id != normalize_id(&self.id) || !within(&self.id, 50) {
            return Err("invalid custom agent id");
        }
        if self.name.is_empty()
            || self.binary.is_empty()
            || self.version_command.is_empty()
            || !within(&self.name, 100)
            || !within(&self.binary, 200)
            || !within(&self.version_command, 300)
            || !within(&self.provider_alias, 50)
            || self.spawn_args.len() > 64
            || self.spawn_args.iter().any(|arg| !within(arg, 200))
            || !matches!(self.protocol.as_str(), "stdio" | "http")
        {
            return Err("invalid custom agent");
        }
        if resolve_probe(&self.binary, &self.version_command, true).is_none() {
            return Err("invalid custom agent version command");
        }
        Ok(())
    }
}

/// Validate the `acp_custom_agents` global setting.
pub(crate) fn validate_setting(value: Value) -> Result<Value, &'static str> {
    let agents: Vec<AgentDef> =
        serde_json::from_value(value).map_err(|_| "invalid custom agents")?;
    if agents.len() > MAX_CUSTOM_AGENTS {
        return Err("too many custom agents");
    }
    let mut ids = std::collections::HashSet::new();
    for agent in &agents {
        agent.validate_custom()?;
        if !ids.insert(agent.id.as_str()) {
            return Err("duplicate custom agent id");
        }
    }
    serde_json::to_value(agents).map_err(|_| "invalid custom agents")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("acp_oracle.json")).unwrap()
    }

    #[test]
    fn built_in_agents_match_the_legacy_registry() {
        let expected: Vec<AgentDef> = serde_json::from_value(oracle()["agents"].clone()).unwrap();
        assert_eq!(built_in(), expected);
    }

    #[test]
    fn version_commands_tokenize_and_probe_like_the_legacy_registry() {
        let oracle = oracle();
        for case in oracle["tokens"].as_array().unwrap() {
            let expected: Option<Vec<String>> = serde_json::from_value(case[1].clone()).unwrap();
            assert_eq!(tokenize(case[0].as_str().unwrap()), expected, "{}", case[0]);
        }
        for case in oracle["probes"].as_array().unwrap() {
            let actual = resolve_probe(
                case[0].as_str().unwrap(),
                case[1].as_str().unwrap(),
                case[2].as_bool().unwrap(),
            )
            .map(|(command, args)| json!({"command": command, "args": args}));
            assert_eq!(actual.unwrap_or(Value::Null), case[3], "{case}");
        }
    }

    #[test]
    fn versions_ids_and_custom_agents_follow_the_legacy_route() {
        assert_eq!(parse_version("codex-cli 0.48.0\nmore"), "0.48.0");
        assert_eq!(parse_version("  v1.2.3-beta_1 (abc)"), "1.2.3-beta_1");
        assert_eq!(parse_version("\nunknown build\nsecond"), "unknown build");
        assert_eq!(normalize_id("My Agent_2"), "my-agent-2");
        assert_eq!(posix_normalize("./a//b/../c/"), "a/c/");
        assert_eq!(posix_normalize("/../x"), "/x");
        assert_eq!(posix_normalize("../x"), "../x");
        assert_eq!(posix_basename("/usr/bin/tool/"), "tool");
        let agent = json!([{
            "id": "my-agent",
            "name": "Mine",
            "binary": "/opt/mine",
            "versionCommand": "mine --version",
            "providerAlias": "mine",
            "spawnArgs": [],
            "protocol": "stdio"
        }]);
        assert_eq!(validate_setting(agent.clone()).unwrap(), agent);
        let mut evil = agent.clone();
        evil[0]["versionCommand"] = json!("node -e x");
        assert!(validate_setting(evil).is_err());
        let mut twice = agent.clone();
        twice.as_array_mut().unwrap().push(agent[0].clone());
        assert!(validate_setting(twice).is_err());
        let mut upper = agent;
        upper[0]["id"] = json!("Mine");
        assert!(validate_setting(upper).is_err());
    }
}
