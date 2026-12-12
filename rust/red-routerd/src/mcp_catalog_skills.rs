//! The skill, agent skill, GitHub skill and plugin MCP tools (legacy
//! `open-sse/mcp-server/tools/{skillTools,agentSkillTools,githubSkillTools,pluginTools}.ts`
//! and their `server.ts` registration loops).
//!
//! Each tool keeps the legacy result shape and scopes. Like the legacy
//! grouped loops, a call is not audited (only a scope refusal is), and a
//! thrown error answers `Error: <sanitized message>`.
//!
//! The skill tools run over the native registry and executor
//! (`skill_registry`) as the caller: a client key acts as itself, and only
//! the instance admin may name another owner with `apiKeyId` (legacy
//! `resolveMcpToolOwnerId`). The agent skill tools read the legacy curated
//! catalog (`mcp_agent_skills.json`, written from
//! `src/shared/constants/agentSkills.ts` through `catalog.ts`) and the exact
//! `skills/<id>/SKILL.md` files bundled with the daemon. The GitHub skill
//! tools port the
//! legacy collector: the repository search over the GitHub API (with
//! `GITHUB_TOKEN`), the blocked-pattern scan and the planned install paths
//! (the legacy only plans them, it never writes).
//!
//! The plugin tools call the native `/api/plugins` routes in process as the
//! caller, so plugin management needs the instance admin (or a management
//! key) as those routes do; the legacy wrote its plugin store directly for
//! any MCP caller past the scope check. `plugin_executions` answers the
//! legacy shape over no recorded executions: nothing in the legacy wrote its
//! `plugin_analytics` table, and the native host records none either.

use super::*;
use crate::control_plane::skill_registry;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[path = "mcp_agent_api.rs"]
pub(crate) mod agent_api;
#[path = "mcp_agent_documents.rs"]
mod documents;

const SKILL_FAILED: &str = "Skill tool execution failed";
const AGENT_SKILL_FAILED: &str = "Agent skill tool execution failed";
const PLUGIN_FAILED: &str = "Plugin tool execution failed";

/// A served result (the grouped legacy tools are not audited).
fn served(value: Value) -> Outcome {
    unaudited(Outcome::ok(value))
}

/// A thrown error: `Error: <sanitized message>`, else the family fallback.
fn thrown(message: &str, fallback: &str) -> Outcome {
    let safe = crate::error_sanitization::sanitize_error_message(message);
    let message = if safe.is_empty() {
        fallback.to_owned()
    } else {
        safe
    };
    unaudited(proxied(Err(message)))
}

fn now_iso() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        });
    iso(ms)
}

/// JavaScript `text.slice(0, units)` over UTF-16 code units.
fn utf16_head(text: &str, units: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|character| {
            used += character.len_utf16();
            used <= units
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Skills (legacy `skillTools.ts`)
// ---------------------------------------------------------------------------

/// Legacy `resolveMcpToolOwnerId`: the caller's key, else the explicit
/// `apiKeyId` (the admin only), else none.
fn skill_owner(context: &ToolContext, args: &Args) -> Option<String> {
    context.caller.key_id.clone().or_else(|| {
        text(args, "apiKeyId")
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    })
}

async fn skill_pool(
    context: &ToolContext,
) -> Result<(&ControlPlane, &crate::storage::Database), String> {
    let control = control(context)?;
    let pool = control.skill_pool().await.map_err(str::to_owned)?;
    Ok((control, pool))
}

/// The skills the owner sees (all of them without an owner).
async fn visible_skills(
    pool: &crate::storage::Database,
    owner: Option<&str>,
) -> Result<Vec<skill_registry::Skill>, String> {
    let skills = skill_registry::list_all(pool)
        .await
        .map_err(str::to_owned)?;
    Ok(match owner {
        None => skills,
        Some(owner) => crate::skill_injection::scoped(&skills, owner)
            .into_iter()
            .cloned()
            .collect(),
    })
}

/// Legacy `omniroute_skills_list`.
async fn skills_list(context: &ToolContext, args: &Args) -> Outcome {
    let owner = skill_owner(context, args);
    let skills = match skill_pool(context).await {
        Ok((_, pool)) => visible_skills(pool, owner.as_deref()).await,
        Err(error) => Err(error),
    };
    let skills = match skills {
        Ok(skills) => skills,
        Err(error) => return thrown(&error, SKILL_FAILED),
    };
    let name = text(args, "name");
    let enabled = args.get("enabled").and_then(Value::as_bool);
    let listed: Vec<Value> = skills
        .iter()
        .filter(|skill| name.is_none_or(|name| skill.name.contains(name)))
        .filter(|skill| enabled.is_none_or(|enabled| skill.enabled == enabled))
        .map(|skill| {
            json!({
                "id": skill.id,
                "name": skill.name,
                "version": skill.version,
                "description": skill.description,
                "enabled": skill.enabled,
                "createdAt": skill.created_at,
            })
        })
        .collect();
    served(json!({"count": listed.len(), "skills": listed}))
}

/// Legacy `omniroute_skills_enable`: the owner's own skill only.
async fn skills_enable(context: &ToolContext, args: &Args) -> Outcome {
    let owner = skill_owner(context, args).unwrap_or_default();
    let skill_id = text(args, "skillId").unwrap_or_default();
    let enabled = args
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or_default();
    let switched = match skill_pool(context).await {
        Ok((_, pool)) => skill_registry::set_owned_enabled(pool, skill_id, &owner, enabled)
            .await
            .map_err(str::to_owned),
        Err(error) => Err(error),
    };
    match switched {
        Ok(true) => served(json!({"success": true, "skillId": skill_id, "enabled": enabled})),
        Ok(false) => thrown(&format!("Skill not found: {skill_id}"), SKILL_FAILED),
        Err(error) => thrown(&error, SKILL_FAILED),
    }
}

/// Legacy `omniroute_skills_execute`: one recorded run of a skill the owner
/// sees, with skills on.
async fn skills_execute(context: &ToolContext, args: &Args) -> Outcome {
    let owner = skill_owner(context, args).unwrap_or_default();
    let skill_name = text(args, "skillName").unwrap_or_default();
    let session = text(args, "sessionId").unwrap_or_default();
    let input = args.get("input").cloned().unwrap_or_else(|| json!({}));
    let (control, pool) = match skill_pool(context).await {
        Ok(store) => store,
        Err(error) => return thrown(&error, SKILL_FAILED),
    };
    if !control.skills_settings().await.enabled {
        return thrown(
            "Skills execution is disabled. Enable Skills in Settings > AI.",
            SKILL_FAILED,
        );
    }
    let skills = match visible_skills(pool, Some(owner.as_str())).await {
        Ok(skills) => skills,
        Err(error) => return thrown(&error, SKILL_FAILED),
    };
    let visible: Vec<&skill_registry::Skill> = skills.iter().collect();
    let Some(skill) = skill_registry::find_skill(&visible, skill_name) else {
        return thrown(&format!("Skill not found: {skill_name}"), SKILL_FAILED);
    };
    if !skill.enabled {
        return thrown(&format!("Skill is disabled: {skill_name}"), SKILL_FAILED);
    }
    // The search and fetch builtins run as the calling key's identity.
    let policies = match context.caller.key_id.as_deref() {
        Some(_) => control.client_policies().await.ok().flatten(),
        None => None,
    };
    let identity = policies
        .as_ref()
        .and_then(|policies| {
            policies.authenticate(&context.forwarded, crate::ProviderProtocol::OpenAi)
        })
        .and_then(|policy| policy.identity())
        .filter(|identity| Some(&*identity.id) == context.caller.key_id.as_deref());
    let caller = identity.map(|identity| (control, identity));
    match skill_registry::record_run(pool, skill, (owner.as_str(), session), caller, &input).await {
        Ok(run) => served(json!({
            "id": run.id,
            "skillId": run.skill_id,
            "status": run.status,
            "output": run.output,
            "error": run.error,
            "duration": run.duration_ms,
            "createdAt": now_iso(),
        })),
        Err(error) => thrown(&error, SKILL_FAILED),
    }
}

/// Legacy `omniroute_skills_executions`: the newest runs, the owner's only
/// when there is one.
async fn skills_executions(context: &ToolContext, args: &Args) -> Outcome {
    let owner = skill_owner(context, args);
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .filter(|limit| *limit > 0)
        .unwrap_or(50);
    let executions = match skill_pool(context).await {
        Ok((_, pool)) => skill_registry::recent_executions(pool, owner.as_deref(), limit)
            .await
            .map_err(str::to_owned),
        Err(error) => Err(error),
    };
    match executions {
        Ok(executions) => {
            let listed: Vec<Value> = executions
                .iter()
                .map(|execution| {
                    json!({
                        "id": execution.id,
                        "skillId": execution.skill_id,
                        "status": execution.status,
                        "duration": execution.duration_ms,
                        "error": execution.error_message,
                        "createdAt": execution.created_at,
                    })
                })
                .collect();
            served(json!({"count": listed.len(), "executions": listed}))
        }
        Err(error) => thrown(&error, SKILL_FAILED),
    }
}

// ---------------------------------------------------------------------------
// Agent skills (legacy `agentSkillTools.ts` over `agentSkills/catalog.ts`)
// ---------------------------------------------------------------------------

/// The legacy curated catalog, as `buildFullSkill` composes it.
static AGENT_SKILLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("mcp_agent_skills.json")).expect("agent skills catalog")
});

/// Legacy `API_SKILL_IDS`, `CLI_SKILL_IDS` and `CONFIG_SKILL_IDS` sizes.
const COVERAGE_TOTALS: [(&str, usize); 3] = [("api", 23), ("cli", 21), ("config", 1)];

/// Legacy computeCoverage over the three first-party categories, excluding
/// the external reference entries just like src/lib/agentSkills/catalog.ts.
fn coverage(present: impl Fn(&str) -> bool, generated_at: &str) -> Value {
    let mut view = Map::new();
    let mut have_total = 0;
    for (category, total) in COVERAGE_TOTALS {
        let have = AGENT_SKILLS
            .iter()
            .filter(|skill| skill["category"] == category)
            .filter_map(|skill| skill["id"].as_str())
            .filter(|id| present(id))
            .count();
        have_total += have;
        view.insert(category.to_owned(), json!({"have": have, "total": total}));
    }
    view.insert("totalSkills".to_owned(), json!(have_total));
    view.insert("generatedAt".to_owned(), json!(generated_at));
    Value::Object(view)
}

fn bundled_coverage() -> Value {
    coverage(|id| documents::markdown(id).is_some(), &now_iso())
}

fn agent_skill_list_view(category: Option<&str>, area: Option<&str>) -> Value {
    let area = area.filter(|s| !s.is_empty());
    let skills: Vec<Value> = AGENT_SKILLS
        .iter()
        .filter(|skill| category.is_none_or(|category| skill["category"] == category))
        .filter(|skill| area.is_none_or(|area| skill["area"] == area))
        .cloned()
        .collect();
    json!({
        "count":skills.len(),
        "coverage":bundled_coverage(),
        "skills":skills,
    })
}

/// Legacy omniroute_agent_skills_list.
fn agent_skills_list(args: &Args) -> Outcome {
    served(agent_skill_list_view(
        text(args, "category"),
        text(args, "area"),
    ))
}

/// Legacy `parseMarkdownFrontmatter`.
fn parse_frontmatter(content: &str) -> (Value, String) {
    static BLOCK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\A---\r?\n((?s:.)*?)\r?\n---\r?\n((?s:.)*)\z").expect("frontmatter")
    });
    static NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^name:\s*([^\n\r\u{2028}\u{2029}]+)").expect("name")
    });
    static DESCRIPTION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^description:\s*([^\n\r\u{2028}\u{2029}]+)").expect("description")
    });
    let Some(block) = BLOCK.captures(content) else {
        return (json!({"name": "", "description": ""}), content.to_owned());
    };
    let yaml = block.get(1).map_or("", |found| found.as_str());
    (
        json!({"name": front_field(&NAME, yaml), "description": front_field(&DESCRIPTION, yaml)}),
        block
            .get(2)
            .map_or_else(String::new, |found| found.as_str().to_owned()),
    )
}

/// One frontmatter field, trimmed and unquoted.
fn front_field(pattern: &regex::Regex, yaml: &str) -> String {
    pattern
        .captures(yaml)
        .and_then(|found| found.get(1))
        .map_or_else(String::new, |found| unquote(found.as_str().trim()))
}

/// JavaScript `.replace(/^["']|["']$/g, "")`.
fn unquote(value: &str) -> String {
    let quote = |character: char| character == '"' || character == '\'';
    let value = value.strip_prefix(quote).unwrap_or(value);
    value.strip_suffix(quote).unwrap_or(value).to_owned()
}

/// As in the filesystem branch of fetchSkillMarkdown. The release bundles
/// each allowed document so that requests never trigger a remote download.
fn skill_markdown(id: &str) -> Option<Value> {
    let raw = documents::markdown(id)?;
    let (frontmatter, body) = parse_frontmatter(raw);
    Some(json!({"id":id,"frontmatter":frontmatter,"body":body,
        "source":"filesystem","fetchedAt":now_iso()}))
}

fn agent_skill_metadata(id: &str) -> Option<&'static Value> {
    AGENT_SKILLS.iter().find(|skill| skill["id"] == id)
}

/// Legacy omniroute_agent_skills_get.
fn agent_skills_get(args: &Args) -> Outcome {
    let id = text(args, "id").unwrap_or_default();
    let Some(skill) = agent_skill_metadata(id) else {
        return thrown(&format!("Skill not found: {id}"), AGENT_SKILL_FAILED);
    };
    let Some(markdown) = skill_markdown(id) else {
        return thrown("Missing bundled skill document", AGENT_SKILL_FAILED);
    };
    let mut view = skill.clone();
    view["markdown"] = markdown;
    served(view)
}

// ---------------------------------------------------------------------------
// GitHub skills (legacy `githubSkillTools.ts` over `githubCollector.ts`)
// ---------------------------------------------------------------------------

const GITHUB_SKILL_FAILED: &str = "GitHub skill tool execution failed";

/// Legacy `BLOCKED_PATTERNS`.
static BLOCKED_PATTERNS: LazyLock<Vec<(regex::Regex, &'static str)>> = LazyLock::new(|| {
    [
        (
            r"(?i)eval\s*\(base64",
            "eval(base64) — dangerous code execution",
        ),
        (
            r"(?i)exec\s*\(base64",
            "exec(base64) — dangerous code execution",
        ),
        (r"(?i)os\.system\(", "os.system() — shell injection risk"),
        (
            r"(?i)subprocess\.Popen\(",
            "subprocess.Popen() — shell spawn",
        ),
        (r"(?i)invoke-expression", "PowerShell Invoke-Expression"),
        (
            r"(?i)-----BEGIN[^\n\r\u{2028}\u{2029}]*PRIVATE KEY-----",
            "Private key leaked",
        ),
        (r"(?i)id_rsa", "SSH private key reference"),
        (r#"password\s*[=:]\s*['"]"#, "Hardcoded password"),
        (r#"api_key\s*[=:]\s*['"]"#, "Hardcoded API key"),
        (r#"secret\s*[=:]\s*['"]"#, "Hardcoded secret"),
        (r"(?i)sk-[a-zA-Z0-9]{20,}", "OpenAI API key pattern"),
        (r"(?i)ghp_[a-zA-Z0-9]{36,}", "GitHub PAT token"),
    ]
    .into_iter()
    .map(|(pattern, description)| {
        (
            regex::Regex::new(pattern).expect("blocked pattern"),
            description,
        )
    })
    .collect()
});

/// Legacy `SKILL_FILE_SIGNALS`.
const SKILL_FILE_SIGNALS: [&str; 16] = [
    "skill.md",
    "skills.md",
    "agents.md",
    "claude.md",
    "codex.md",
    "cursor.md",
    "copilot.md",
    ".cursorrules",
    ".clauderules",
    ".windsurfrules",
    "copilot-instructions",
    "agent.md",
    "context.md",
    "instructions.md",
    "rules.md",
    "conventions.md",
];

/// Legacy `HIGH_VALUE_KEYWORDS`.
const HIGH_VALUE_KEYWORDS: [&str; 15] = [
    "agent",
    "skill",
    "cursor",
    "copilot",
    "claude",
    "codex",
    "gemini",
    "opencode",
    "hermes",
    "windsurf",
    "mcp",
    "llm",
    "autonomous",
    "orchestrat",
    "workflow",
];

/// Legacy `AGENT_TOPICS`.
const AGENT_TOPICS: [&str; 18] = [
    "agent",
    "ai-agent",
    "llm-agent",
    "agentic-ai",
    "agent-framework",
    "autonomous-agent",
    "multi-agent",
    "mcp",
    "mcp-server",
    "mcp-tool",
    "claude",
    "claude-code",
    "cursor-ai",
    "copilot",
    "codex",
    "prompt-engineering",
    "context-engineering",
    "ai-toolkit",
];

/// Legacy `KNOWN_GOLD_REPOS`.
const KNOWN_GOLD_REPOS: [&str; 10] = [
    "addyosmani/agent-skills",
    "K-Dense-AI/scientific-agent-skills",
    "modelcontextprotocol/servers",
    "continuedev/continue",
    "aider-ai/aider",
    "Significant-Gravitas/AutoGPT",
    "crewAIInc/crewAI",
    "microsoft/autogen",
    "langchain-ai/langchain",
    "openai/codex",
];

/// Legacy `INSTALL_TARGETS` and `INSTALL_PATHS`.
const INSTALL_TARGETS: [(&str, &str); 4] = [
    ("hermes", "~/AppData/Local/hermes/skills/{category}"),
    ("claude", "~/.claude/skills/{category}"),
    ("gemini", "~/.gemini/skills/{category}"),
    ("opencode", "~/.opencode/skills/{category}"),
];

/// Legacy `QUERY_STRATEGIES` (file, name, then description queries).
const QUERY_STRATEGIES: [&str; 20] = [
    "filename:SKILL.md stars:>=1",
    "filename:CLAUDE.md stars:>=1",
    "filename:CODEX.md stars:>=1",
    "filename:CURSOR.md stars:>=1",
    "filename:.cursorrules stars:>=1",
    "filename:AGENTS.md stars:>=1",
    "filename:COPILOT.md stars:>=1",
    "filename:.clauderules stars:>=1",
    "filename:copilot-instructions.md stars:>=1",
    "filename:INSTRUCTIONS.md stars:>=1",
    "agent skill in:name stars:>=3",
    "skill-pack in:name stars:>=3",
    "cursor rules in:name stars:>=3",
    "claude rules in:name stars:>=3",
    "agent codex in:name stars:>=3",
    "mcp server in:name,topic stars:>=3",
    "llm agent in:name stars:>=5",
    "agent skill in:description stars:>=5",
    "SKILL.md in:description stars:>=3",
    "LLM agent tool in:description stars:>=5",
];

/// What `scoreRepo` reads of a repository.
struct RepoSignals<'a> {
    full_name: &'a str,
    description: &'a str,
    stars: f64,
    forks: f64,
    has_license: bool,
    topics: &'a [&'a str],
}

/// Legacy `scoreRepo`: agent-skill relevance from metadata, 0.0 to 1.0.
fn score_repo(repo: &RepoSignals<'_>) -> f64 {
    if KNOWN_GOLD_REPOS.contains(&repo.full_name) {
        return 0.98;
    }
    let name = repo.full_name.to_lowercase();
    let desc = repo.description.to_lowercase();
    let mut stars = repo.stars;
    let mut points = 0.0;
    let mut bonus = 0.0;
    let mut awesome = false;
    let mut has_skill_file = false;
    if name.contains("awesome") || desc.contains("curated list") || desc.contains("awesome list") {
        awesome = true;
        points += 0.3;
    }
    if SKILL_FILE_SIGNALS
        .iter()
        .any(|signal| name.contains(signal))
    {
        points += 0.22;
        has_skill_file = true;
    }
    for signal in [".md", "skill", "agent", "rules", "instructions"] {
        if name.contains(signal) {
            points += 0.02;
        }
        if desc.contains(signal) {
            points += 0.01;
        }
    }
    for keyword in HIGH_VALUE_KEYWORDS {
        if name.contains(keyword) {
            points += 0.04;
        }
        if desc.contains(keyword) {
            points += 0.02;
        }
    }
    let topic_match = repo
        .topics
        .iter()
        .filter(|topic| AGENT_TOPICS.contains(*topic))
        .count();
    points += topic_match as f64 * 0.06;
    if awesome {
        stars = stars.min(1000.0);
    }
    if stars > 20000.0 {
        bonus = (stars / 30000.0).min(0.7);
    } else if stars > 5000.0 {
        bonus = stars / 15000.0;
    } else if stars > 1000.0 {
        bonus = stars / 10000.0;
    } else if stars > 300.0 {
        bonus = stars / 8000.0;
    } else if stars > 100.0 {
        bonus = stars / 12000.0;
    } else if stars > 50.0 {
        bonus = stars / 15000.0;
    }
    if repo.forks > 500.0 {
        bonus += 0.05;
    } else if repo.forks > 100.0 {
        bonus += 0.03;
    }
    if repo.has_license {
        points += 0.03;
    }
    if stars < 300.0 && !awesome {
        points += 0.06;
    }
    let base = match (awesome, has_skill_file) {
        (_, true) => 0.38,
        (true, false) => 0.16,
        (false, false) => 0.28,
    };
    let mut score = ((points + bonus) * 0.48 + base).min(1.0);
    if awesome && !has_skill_file {
        score = score.min(0.82);
    }
    round4(score)
}

/// Legacy `scanText`: the first match of each blocked pattern, with up to
/// 10 UTF-16 units before and 20 after it.
fn scan_text(text: &str) -> Vec<Value> {
    let units: Vec<u16> = text.encode_utf16().collect();
    BLOCKED_PATTERNS
        .iter()
        .filter_map(|(pattern, description)| {
            let found = pattern.find(text)?;
            let start = text[..found.start()].encode_utf16().count();
            let end = start + found.as_str().encode_utf16().count();
            let window = &units[start.saturating_sub(10)..(end + 20).min(units.len())];
            let context = String::from_utf16_lossy(window).replace('\n', " ");
            Some(json!({"pattern": description, "context": format!("...{context}...")}))
        })
        .collect()
}

/// Legacy `inferCategory`.
fn infer_category(full_name: &str, description: &str) -> &'static str {
    const MAPPING: [(&str, &[&str]); 8] = [
        (
            "security",
            &[
                "security",
                "pentest",
                "exploit",
                "malware",
                "forensics",
                "vulnerability",
            ],
        ),
        (
            "data-science",
            &["data", "analytics", "pandas", "ml", "model", "train"],
        ),
        (
            "devops",
            &["deploy", "docker", "k8s", "terraform", "ci/cd", "pipeline"],
        ),
        ("creative", &["design", "image", "video", "art", "music"]),
        (
            "productivity",
            &["email", "doc", "slide", "report", "calendar"],
        ),
        ("research", &["paper", "arxiv", "academic", "literature"]),
        (
            "software-development",
            &["code", "refactor", "test", "lint", "review", "debug"],
        ),
        ("media", &["youtube", "transcript", "gif", "video", "audio"]),
    ];
    let text = format!("{full_name} {description}").to_lowercase();
    MAPPING
        .iter()
        .find(|(_, keywords)| keywords.iter().any(|keyword| text.contains(keyword)))
        .map_or("imported-github", |(category, _)| *category)
}

/// Legacy `resolveInstallPath` with the home directory given.
fn install_path(target: &str, skill_name: &str, description: &str, home: &str) -> Option<String> {
    let (_, template) = INSTALL_TARGETS.iter().find(|(name, _)| *name == target)?;
    let category = infer_category(skill_name, description);
    Some(
        template
            .replacen("{category}", category, 1)
            .replacen('~', home, 1),
    )
}

/// JavaScript `encodeURIComponent`.
fn encode_component(value: &str) -> String {
    const COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(value, COMPONENT).to_string()
}

/// One discovered repository (legacy `GitHubSkillRepo`, as listed).
struct FoundRepo {
    view: Value,
    full_name: String,
    description: String,
    score: f64,
}

/// One search result item as a found repository.
fn found_repo(item: &Value) -> FoundRepo {
    let full_name = item["full_name"].as_str().unwrap_or_default().to_owned();
    let description = item["description"]
        .as_str()
        .filter(|text| !text.is_empty())
        .unwrap_or_default()
        .to_owned();
    let stars = item["stargazers_count"].as_f64().unwrap_or(0.0);
    let topics = match &item["topics"] {
        Value::Array(topics) if !topics.is_empty() => Value::Array(topics.clone()),
        _ => json!([]),
    };
    let topic_names: Vec<&str> = topics
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let score = score_repo(&RepoSignals {
        full_name: &full_name,
        description: &description,
        stars,
        forks: item["forks_count"].as_f64().unwrap_or(0.0),
        has_license: crate::plugins::js_truthy(&item["license"]),
        topics: &topic_names,
    });
    let lower = full_name.to_lowercase();
    let license = item["license"]["spdx_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map_or(Value::Null, |id| json!(id));
    FoundRepo {
        view: json!({
            "fullName": full_name,
            "stars": num(stars),
            "score": score,
            "description": utf16_head(&description, 200),
            "topics": topics,
            "htmlUrl": item["html_url"],
            "hasSkillFile": SKILL_FILE_SIGNALS.iter().any(|signal| lower.contains(signal)),
            "license": license,
        }),
        full_name,
        description,
        score,
    }
}

/// Legacy `searchGitHubSkills`: the query strategies in order until enough
/// repositories are found, each at most once and with enough stars.
async fn search_repos(
    context: &ToolContext,
    min_stars: f64,
    max_results: f64,
) -> (Vec<FoundRepo>, Vec<String>) {
    let token = std::env::var("GITHUB_TOKEN").unwrap_or_default();
    let mut seen = HashSet::new();
    let mut repos: Vec<FoundRepo> = Vec::new();
    let mut errors = Vec::new();
    for query in QUERY_STRATEGIES {
        if repos.len() as f64 >= max_results {
            break;
        }
        let url = format!(
            "https://api.github.com/search/repositories?q={}&sort=stars&per_page=30",
            encode_component(query)
        );
        let mut request = context
            .state
            .client
            .get(url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::USER_AGENT, "red-router")
            .timeout(Duration::from_secs(10));
        if !token.is_empty() {
            request = request.bearer_auth(&token);
        }
        let failed = |error: &reqwest::Error| {
            let reason = if error.is_timeout() {
                "The operation was aborted due to timeout"
            } else {
                "fetch failed"
            };
            format!("Query \"{}…\" failed: {reason}", utf16_head(query, 30))
        };
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                errors.push(failed(&error));
                continue;
            }
        };
        let status = response.status().as_u16();
        if !response.status().is_success() {
            if status == 403 {
                errors.push("GitHub API rate limited — add a GITHUB_TOKEN".to_owned());
                break;
            }
            if status != 422 {
                errors.push(format!(
                    "GitHub API {status} for query: {}",
                    utf16_head(query, 40)
                ));
            }
            continue;
        }
        let data: Value = match response.json().await {
            Ok(data) => data,
            Err(error) => {
                errors.push(failed(&error));
                continue;
            }
        };
        for item in data["items"].as_array().into_iter().flatten() {
            if repos.len() as f64 >= max_results {
                break;
            }
            let full_name = item["full_name"].as_str().unwrap_or_default();
            if seen.contains(full_name)
                || item["stargazers_count"].as_f64().unwrap_or(0.0) < min_stars
            {
                continue;
            }
            seen.insert(full_name.to_owned());
            repos.push(found_repo(item));
        }
    }
    repos.sort_by(|left, right| right.score.total_cmp(&left.score));
    (repos, errors)
}

/// Legacy `omniroute_github_skills_search`.
async fn github_skills_search(context: &ToolContext, args: &Args) -> Outcome {
    let setting =
        |key: &str, fallback: f64| args.get(key).and_then(Value::as_f64).unwrap_or(fallback);
    let (repos, errors) = search_repos(
        context,
        setting("minStars", 1.0),
        setting("maxResults", 50.0),
    )
    .await;
    let min_score = setting("minScore", 0.0);
    let query = text(args, "query")
        .filter(|query| !query.is_empty())
        .map(str::to_lowercase);
    let skills: Vec<Value> = repos
        .into_iter()
        .filter(|repo| min_score <= 0.0 || repo.score >= min_score)
        .filter(|repo| {
            query.as_deref().is_none_or(|query| {
                repo.full_name.to_lowercase().contains(query)
                    || repo.description.to_lowercase().contains(query)
            })
        })
        .map(|repo| repo.view)
        .collect();
    let mut result = json!({"skills": skills, "total": skills.len()});
    if !errors.is_empty() {
        result["errors"] = json!(errors);
    }
    served(result)
}

/// Legacy `omniroute_github_skills_scan`.
fn github_skills_scan(args: &Args) -> Outcome {
    let findings = scan_text(text(args, "content").unwrap_or_default());
    served(json!({
        "repoName": text(args, "repoName").unwrap_or_default(),
        "clean": findings.is_empty(),
        "findings": findings,
    }))
}

/// Legacy `omniroute_github_skills_install`: the planned install paths
/// (the legacy never cloned or wrote anything).
fn github_skills_install(args: &Args) -> Outcome {
    let repo_name = text(args, "repoName").unwrap_or_default();
    let skill_name = repo_name
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(repo_name);
    let description = text(args, "description").unwrap_or_default();
    let home = ["HOME", "USERPROFILE"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|home| !home.is_empty()))
        .unwrap_or_default();
    let targets: Vec<&str> = match args.get("targets").and_then(Value::as_array) {
        Some(targets) => targets.iter().filter_map(Value::as_str).collect(),
        None => vec!["hermes"],
    };
    let results: Vec<Value> = targets
        .iter()
        .map(
            |target| match install_path(target, skill_name, description, &home) {
                Some(dest) => {
                    json!({"target": target, "ok": true, "action": "planned", "destDir": dest})
                }
                None => json!({
                    "target": target,
                    "ok": false,
                    "action": "error",
                    "error": format!("Unknown install target: {target}"),
                }),
            },
        )
        .collect();
    let all_ok = results.iter().all(|result| result["ok"] == true);
    served(json!({
        "repoName": repo_name,
        "skillName": skill_name,
        "results": results,
        "allOk": all_ok,
    }))
}

// ---------------------------------------------------------------------------
// Plugins (legacy `pluginTools.ts`) over the native `/api/plugins` routes
// ---------------------------------------------------------------------------

/// A plugin route failure: its status and the error message it answered.
struct RouteError {
    status: Option<u16>,
    message: String,
}

/// Call a plugin route as the caller.
async fn plugin_route(
    context: &ToolContext,
    method: axum::http::Method,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, RouteError> {
    api(context, method, path, body, MANAGEMENT_TIMEOUT)
        .await
        .map_err(|error| route_error(&error))
}

/// The status and message of an `api` failure
/// (`RedRouter API error [status]: body`).
fn route_error(error: &str) -> RouteError {
    let parsed = error
        .strip_prefix("RedRouter API error [")
        .and_then(|rest| rest.split_once("]: "));
    let Some((status, body)) = parsed else {
        return RouteError {
            status: None,
            message: error.to_owned(),
        };
    };
    let body: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let message = body["error"]
        .as_str()
        .or_else(|| body["error"]["message"].as_str())
        .map_or_else(|| error.to_owned(), str::to_owned);
    RouteError {
        status: status.parse().ok(),
        message,
    }
}

fn plugin_path(name: &str, action: &str) -> String {
    format!("/api/plugins/{}{action}", encode(name))
}

/// Legacy `plugin_list`.
async fn plugin_list(context: &ToolContext, args: &Args) -> Outcome {
    let path = match text(args, "status") {
        Some(status) => format!("/api/plugins?status={status}"),
        None => "/api/plugins".to_owned(),
    };
    match plugin_route(context, axum::http::Method::GET, &path, None).await {
        Ok(listed) => {
            let plugins: Vec<Value> = listed["plugins"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|plugin| {
                    json!({
                        "name": plugin["name"],
                        "version": plugin["version"],
                        "description": plugin["description"],
                        "status": plugin["status"],
                        "enabled": plugin["enabled"],
                        "hooks": plugin["hooks"],
                        "permissions": plugin["permissions"],
                        "installedAt": plugin["installedAt"],
                        "activatedAt": plugin["activatedAt"],
                    })
                })
                .collect();
            served(json!({ "plugins": plugins }))
        }
        Err(error) => thrown(&error.message, PLUGIN_FAILED),
    }
}

/// Legacy `validatePluginPath`: no NUL, absolute, and no traversal left
/// once normalized.
fn safe_plugin_path(raw: &str) -> Result<String, &'static str> {
    if raw.contains('\0') {
        return Err("Invalid path: contains null bytes");
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("Path must be absolute");
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other),
        }
    }
    let normalized = normalized.to_string_lossy().into_owned();
    if normalized.contains("..") || normalized.contains('~') {
        return Err("Invalid path: directory traversal detected");
    }
    Ok(normalized)
}

/// Legacy `plugin_install`.
async fn plugin_install(context: &ToolContext, args: &Args) -> Outcome {
    let path = match safe_plugin_path(text(args, "path").unwrap_or_default()) {
        Ok(path) => path,
        Err(error) => return thrown(error, PLUGIN_FAILED),
    };
    let body = json!({ "path": path });
    match plugin_route(
        context,
        axum::http::Method::POST,
        "/api/plugins",
        Some(&body),
    )
    .await
    {
        Ok(installed) => {
            let plugin = &installed["plugin"];
            served(json!({
                "success": true,
                "plugin": {
                    "name": plugin["name"],
                    "version": plugin["version"],
                    "status": plugin["status"],
                },
            }))
        }
        Err(error) => thrown(&error.message, PLUGIN_FAILED),
    }
}

/// Legacy `plugin_activate`, `plugin_deactivate` and `plugin_uninstall`: a
/// failure answers `{success: false, error}`.
async fn plugin_lifecycle(context: &ToolContext, args: &Args, action: &str) -> Outcome {
    let name = text(args, "name").unwrap_or_default();
    let (method, path, done) = match action {
        "activate" => (
            axum::http::Method::POST,
            plugin_path(name, "/activate"),
            "activated",
        ),
        "deactivate" => (
            axum::http::Method::POST,
            plugin_path(name, "/deactivate"),
            "deactivated",
        ),
        _ => (
            axum::http::Method::DELETE,
            plugin_path(name, ""),
            "uninstalled",
        ),
    };
    match plugin_route(context, method, &path, None).await {
        Ok(_) => served(json!({"success": true, "message": format!("Plugin '{name}' {done}")})),
        Err(error) => served(json!({"success": false, "error": error.message})),
    }
}

/// Legacy `plugin_configure`: read the configuration, or merge new values
/// over it (validated against the plugin's `configSchema` by the route).
async fn plugin_configure(context: &ToolContext, args: &Args) -> Outcome {
    let name = text(args, "name").unwrap_or_default();
    let not_found =
        || served(json!({"success": false, "error": format!("Plugin '{name}' not found")}));
    let path = plugin_path(name, "/config");
    let current = match plugin_route(context, axum::http::Method::GET, &path, None).await {
        Ok(current) => current,
        Err(error) if error.status == Some(404) => return not_found(),
        Err(error) => return thrown(&error.message, PLUGIN_FAILED),
    };
    let Some(update) = args.get("config").and_then(Value::as_object) else {
        return served(json!({
            "config": current["config"],
            "configSchema": current["configSchema"],
        }));
    };
    let mut merged = current["config"].as_object().cloned().unwrap_or_default();
    merged.extend(
        update
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    let body = json!({ "config": merged });
    match plugin_route(context, axum::http::Method::PUT, &path, Some(&body)).await {
        Ok(_) => served(json!({"success": true, "config": merged})),
        Err(error) if error.status == Some(404) => not_found(),
        // The legacy answers a generic message, not the field-level detail.
        Err(error) if error.status == Some(400) => served(json!({
            "success": false,
            "error": "Config validation failed: one or more values are invalid",
        })),
        Err(error) => thrown(&error.message, PLUGIN_FAILED),
    }
}

/// Legacy `plugin_executions`: per-plugin execution rows or summaries; no
/// execution is recorded (see the module notes).
async fn plugin_executions(context: &ToolContext, args: &Args) -> Outcome {
    if text(args, "name").is_some() {
        return served(json!({"metrics": []}));
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_f64)
        .unwrap_or(20.0)
        .max(1.0) as usize;
    match plugin_route(context, axum::http::Method::GET, "/api/plugins", None).await {
        Ok(listed) => {
            let metrics: Vec<Value> = listed["plugins"]
                .as_array()
                .into_iter()
                .flatten()
                .take(limit)
                .map(|_| {
                    json!({"totalCalls": 0, "successCount": 0, "failureCount": 0, "avgDurationMs": 0})
                })
                .collect();
            served(json!({ "metrics": metrics }))
        }
        Err(error) => thrown(&error.message, PLUGIN_FAILED),
    }
}

/// Legacy `plugin_scan`.
async fn plugin_scan(context: &ToolContext) -> Outcome {
    match plugin_route(context, axum::http::Method::POST, "/api/plugins/scan", None).await {
        Ok(scanned) => served(json!({
            "discovered": scanned["discovered"],
            "errors": scanned["errors"],
        })),
        Err(error) => thrown(&error.message, PLUGIN_FAILED),
    }
}

// ---------------------------------------------------------------------------
// Dispatch and listing
// ---------------------------------------------------------------------------

/// Whether a tool is one of these.
pub(super) fn serves(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.name == name)
}

pub(super) async fn execute(name: &str, context: &ToolContext, args: &Args) -> Outcome {
    match name {
        "omniroute_skills_list" => skills_list(context, args).await,
        "omniroute_skills_enable" => skills_enable(context, args).await,
        "omniroute_skills_execute" => skills_execute(context, args).await,
        "omniroute_skills_executions" => skills_executions(context, args).await,
        "omniroute_agent_skills_list" => agent_skills_list(args),
        "omniroute_agent_skills_get" => agent_skills_get(args),
        "omniroute_agent_skills_coverage" => served(bundled_coverage()),
        "omniroute_github_skills_search" => github_skills_search(context, args).await,
        "omniroute_github_skills_scan" => github_skills_scan(args),
        "omniroute_github_skills_install" => github_skills_install(args),
        "plugin_list" => plugin_list(context, args).await,
        "plugin_install" => plugin_install(context, args).await,
        "plugin_activate" => plugin_lifecycle(context, args, "activate").await,
        "plugin_deactivate" => plugin_lifecycle(context, args, "deactivate").await,
        "plugin_uninstall" => plugin_lifecycle(context, args, "uninstall").await,
        "plugin_configure" => plugin_configure(context, args).await,
        "plugin_executions" => plugin_executions(context, args).await,
        "plugin_scan" => plugin_scan(context).await,
        _ => thrown(
            &format!("Tool {name} is not available"),
            GITHUB_SKILL_FAILED,
        ),
    }
}

/// zod `z.number().min(min).max(max)`, optional.
fn optional_range(args: &Args, key: &str, min: f64, max: f64) -> bool {
    args.get(key).is_none_or(|value| {
        value
            .as_f64()
            .is_some_and(|number| (min..=max).contains(&number))
    })
}

fn object_valid(args: &Args, key: &str, required: bool) -> bool {
    match args.get(key) {
        None => !required,
        Some(value) => value.is_object(),
    }
}

fn targets_valid(args: &Args) -> bool {
    args.get("targets").is_none_or(|targets| {
        targets.as_array().is_some_and(|targets| {
            targets.iter().all(|target| {
                target
                    .as_str()
                    .is_some_and(|target| INSTALL_TARGETS.iter().any(|(name, _)| *name == target))
            })
        })
    })
}

fn name_schema() -> Value {
    object_schema(
        json!({"name": {"type": "string", "description": "Plugin name (kebab-case)"}}),
        &["name"],
    )
}

pub(super) static TOOLS: [Tool; 18] = [
    Tool {
        name: "omniroute_skills_list",
        description: "List all registered skills with optional filtering by API key or name",
        scopes: &["read:skills"],
        source_endpoints: &["/api/skills"],
        schema: || {
            object_schema(
                json!({
                    "apiKeyId": {"type": "string"},
                    "name": {"type": "string"},
                    "enabled": {"type": "boolean"}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "apiKeyId")
                && optional_string(args, "name")
                && optional_bool(args, "enabled")
        },
    },
    Tool {
        name: "omniroute_skills_enable",
        description: "Enable or disable a specific skill by ID",
        scopes: &["write:skills"],
        source_endpoints: &["/api/skills/{id}"],
        schema: || {
            object_schema(
                json!({
                    "apiKeyId": {"type": "string"},
                    "skillId": {"type": "string"},
                    "enabled": {"type": "boolean"}
                }),
                &["apiKeyId", "skillId", "enabled"],
            )
        },
        validate: |args| {
            required_string(args, "apiKeyId")
                && required_string(args, "skillId")
                && args.get("enabled").is_some_and(Value::is_boolean)
        },
    },
    Tool {
        name: "omniroute_skills_execute",
        description: "Execute a skill with provided input and return the result",
        scopes: &["execute:skills"],
        source_endpoints: &["/api/skills/executions"],
        schema: || {
            object_schema(
                json!({
                    "apiKeyId": {"type": "string"},
                    "skillName": {"type": "string"},
                    "input": {"type": "object", "propertyNames": {"type": "string"}, "additionalProperties": {}},
                    "sessionId": {"type": "string"}
                }),
                &["apiKeyId", "skillName", "input"],
            )
        },
        validate: |args| {
            required_string(args, "apiKeyId")
                && required_string(args, "skillName")
                && object_valid(args, "input", true)
                && optional_string(args, "sessionId")
        },
    },
    Tool {
        name: "omniroute_skills_executions",
        description: "List recent skill execution history",
        scopes: &["read:skills"],
        source_endpoints: &["/api/skills/executions"],
        schema: || {
            object_schema(
                json!({
                    "apiKeyId": {"type": "string"},
                    "limit": {"type": "integer", "exclusiveMinimum": 0, "maximum": 100}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "apiKeyId")
                && args.get("limit").is_none_or(|limit| {
                    limit
                        .as_f64()
                        .is_some_and(|limit| limit.fract() == 0.0 && (1.0..=100.0).contains(&limit))
                })
        },
    },
    Tool {
        name: "omniroute_agent_skills_list",
        description: "List RedRouter agent skills with optional filtering by category (api/cli/config) or area. Returns skill metadata including id, name, description, endpoints/commands, and URLs.",
        scopes: &["read:catalog"],
        source_endpoints: &["/api/agent-skills"],
        schema: || {
            object_schema(
                json!({
                    "category": {"type": "string", "enum": ["api", "cli", "config"], "description": "Filter by category: 'api', 'cli', or 'config'"},
                    "area": {"type": "string", "description": "Filter by area (e.g. 'providers', 'models', 'cli-serve')"}
                }),
                &[],
            )
        },
        validate: |args| {
            enum_valid(args, "category", &["api", "cli", "config"], false)
                && optional_string(args, "area")
        },
    },
    Tool {
        name: "omniroute_agent_skills_get",
        description: "Get detailed metadata and SKILL.md markdown for a single agent skill by its canonical ID. Returns all skill fields plus the raw markdown content.",
        scopes: &["read:catalog"],
        source_endpoints: &["/api/agent-skills/:id", "/api/agent-skills/:id/raw"],
        schema: || {
            object_schema(
                json!({"id": {"type": "string", "description": "Canonical skill ID (e.g. 'red-router-providers', 'cli-serve')"}}),
                &["id"],
            )
        },
        validate: |args| required_string(args, "id"),
    },
    Tool {
        name: "omniroute_agent_skills_coverage",
        description: "Returns the current SKILL.md coverage stats: how many of the 23 API, 21 CLI, and 1 config skill have generated SKILL.md files on the filesystem vs the catalog total.",
        scopes: &["read:catalog"],
        source_endpoints: &["/api/agent-skills"],
        schema: || object_schema(json!({}), &[]),
        validate: |_| true,
    },
    Tool {
        name: "omniroute_github_skills_search",
        description: "Search GitHub for agent skill repositories that contain SKILL.md, CLAUDE.md, .cursorrules, or similar agent configuration files. Returns scored results sorted by relevance. Scores are 0.0–1.0 based on stars, name signals, description keywords, and topic tags. Ideal for discovering community agent skills from GitHub.",
        scopes: &["read:skills"],
        source_endpoints: &["/api/github-skills"],
        schema: || {
            object_schema(
                json!({
                    "query": {"type": "string", "description": "Optional search text to filter results"},
                    "minStars": {"type": "number", "minimum": 0, "maximum": 100000, "default": 1, "description": "Minimum GitHub stars"},
                    "maxResults": {"type": "number", "minimum": 1, "maximum": 500, "default": 50, "description": "Max repos to return"},
                    "minScore": {"type": "number", "minimum": 0, "maximum": 1, "default": 0, "description": "Minimum relevance score filter"}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "query")
                && optional_range(args, "minStars", 0.0, 100_000.0)
                && optional_range(args, "maxResults", 1.0, 500.0)
                && optional_range(args, "minScore", 0.0, 1.0)
        },
    },
    Tool {
        name: "omniroute_github_skills_scan",
        description: "Scan SKILL.md or README content from a GitHub repo for blocked patterns including eval(base64), hardcoded secrets (API keys, passwords, private keys), dangerous function calls (os.system, subprocess.Popen), and other malware indicators. Returns findings with context or 'clean' status.",
        scopes: &["read:skills"],
        source_endpoints: &["/api/github-skills"],
        schema: || {
            object_schema(
                json!({
                    "repoName": {"type": "string", "description": "Full repo name (e.g. 'user/repo')"},
                    "content": {"type": "string", "description": "SKILL.md or README content to scan"}
                }),
                &["repoName", "content"],
            )
        },
        validate: |args| required_string(args, "repoName") && required_string(args, "content"),
    },
    Tool {
        name: "omniroute_github_skills_install",
        description: "Preview or plan the installation of a discovered GitHub skill into one or more agent directories (Hermes: ~/AppData/Local/hermes/skills/, Claude: ~/.claude/skills/, Gemini: ~/.gemini/skills/, OpenCode: ~/.opencode/skills/). Categorizes the skill based on its name and description. Returns the target paths where the skill would be installed.",
        scopes: &["read:skills", "write:skills"],
        source_endpoints: &["/api/github-skills"],
        schema: || {
            object_schema(
                json!({
                    "repoName": {"type": "string", "description": "Full repo name to install"},
                    "targets": {
                        "type": "array",
                        "items": {"type": "string", "enum": ["hermes", "claude", "gemini", "opencode"]},
                        "default": ["hermes"],
                        "description": "Where to install the skill"
                    },
                    "description": {"type": "string", "default": "", "description": "Repo description for category inference"}
                }),
                &["repoName"],
            )
        },
        validate: |args| {
            required_string(args, "repoName")
                && targets_valid(args)
                && optional_string(args, "description")
        },
    },
    Tool {
        name: "plugin_list",
        description: "List all installed plugins with their status, hooks, and metadata.",
        scopes: &["read:plugins"],
        source_endpoints: &["/api/plugins"],
        schema: || {
            object_schema(
                json!({"status": {"type": "string", "enum": crate::plugins::STATUSES, "description": "Filter by plugin status"}}),
                &[],
            )
        },
        validate: |args| enum_valid(args, "status", &crate::plugins::STATUSES, false),
    },
    Tool {
        name: "plugin_install",
        description: "Install a plugin from a local directory path.",
        scopes: &["write:plugins"],
        source_endpoints: &["/api/plugins"],
        schema: || {
            object_schema(
                json!({"path": {"type": "string", "description": "Absolute path to the plugin directory containing plugin.json"}}),
                &["path"],
            )
        },
        validate: |args| required_string(args, "path"),
    },
    Tool {
        name: "plugin_activate",
        description: "Activate an installed plugin (loads hooks into the request pipeline).",
        scopes: &["write:plugins"],
        source_endpoints: &["/api/plugins/{name}/activate"],
        schema: name_schema,
        validate: |args| required_string(args, "name"),
    },
    Tool {
        name: "plugin_deactivate",
        description: "Deactivate an active plugin (unloads hooks from the request pipeline).",
        scopes: &["write:plugins"],
        source_endpoints: &["/api/plugins/{name}/deactivate"],
        schema: name_schema,
        validate: |args| required_string(args, "name"),
    },
    Tool {
        name: "plugin_uninstall",
        description: "Uninstall a plugin (deactivates, removes files, removes from DB).",
        scopes: &["write:plugins"],
        source_endpoints: &["/api/plugins/{name}"],
        schema: name_schema,
        validate: |args| required_string(args, "name"),
    },
    Tool {
        name: "plugin_configure",
        description: "Get or update a plugin's configuration.",
        scopes: &["write:plugins"],
        source_endpoints: &["/api/plugins/{name}/config"],
        schema: || {
            object_schema(
                json!({
                    "name": {"type": "string", "description": "Plugin name"},
                    "config": {"type": "object", "propertyNames": {"type": "string"}, "additionalProperties": {}, "description": "New config values to merge (omit to just read current config)"}
                }),
                &["name"],
            )
        },
        validate: |args| required_string(args, "name") && object_valid(args, "config", false),
    },
    Tool {
        name: "plugin_executions",
        description: "View plugin execution metrics (from plugin_analytics table).",
        scopes: &["read:plugins"],
        source_endpoints: &["/api/plugins"],
        schema: || {
            object_schema(
                json!({
                    "name": {"type": "string", "description": "Filter by plugin name"},
                    "limit": {"type": "number", "minimum": 1, "maximum": 100, "default": 20, "description": "Max results to return"}
                }),
                &[],
            )
        },
        validate: |args| optional_string(args, "name") && optional_range(args, "limit", 1.0, 100.0),
    },
    Tool {
        name: "plugin_scan",
        description: "Scan the plugin directory for new plugins and sync with DB.",
        scopes: &["write:plugins"],
        source_endpoints: &["/api/plugins/scan"],
        schema: || object_schema(json!({}), &[]),
        validate: |_| true,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_skills_catalog_matches_the_legacy_totals() {
        assert_eq!(AGENT_SKILLS.len(), 55);
        for (category, total) in COVERAGE_TOTALS {
            assert_eq!(
                AGENT_SKILLS
                    .iter()
                    .filter(|skill| skill["category"] == category)
                    .count(),
                total
            );
        }
        let entry = &AGENT_SKILLS[0];
        assert_eq!(entry["id"], "red-router-auth");
        assert_eq!(entry["endpoints"], json!([]));
        assert!(entry.get("cliCommands").is_none());
        assert_eq!(bundled_coverage()["totalSkills"], 45);
        for skill in AGENT_SKILLS.iter() {
            let id = skill["id"].as_str().unwrap();
            let markdown = skill_markdown(id).expect("all curated IDs have a bundled document");
            assert_eq!(markdown["id"], id);
            assert_eq!(markdown["source"], "filesystem");
            assert!(!markdown["body"].as_str().unwrap().is_empty(), "{id}");
        }
        for path in [
            "../secrets",
            "C:/Windows",
            "/etc/passwd",
            "red-router-auth/../red-router-chat",
            "red-router-auth/SKILL.md",
        ] {
            assert!(skill_markdown(path).is_none());
        }
        let missing = coverage(|_| false, "2026-01-01T00:00:00.000Z");
        assert_eq!(
            missing,
            json!({
                "api": {"have": 0, "total": 23},
                "cli": {"have": 0, "total": 21},
                "config": {"have": 0, "total": 1},
                "totalSkills": 0,
                "generatedAt": "2026-01-01T00:00:00.000Z"
            })
        );
    }

    #[test]
    fn frontmatter_follows_the_legacy_parser() {
        let (frontmatter, body) =
            parse_frontmatter("---\r\nname: \"Providers\"\ndescription: Manage 'em'\n---\nBody\n");
        assert_eq!(
            frontmatter,
            json!({"name": "Providers", "description": "Manage 'em"})
        );
        assert_eq!(body, "Body\n");
        let (frontmatter, body) = parse_frontmatter("# No frontmatter");
        assert_eq!(frontmatter, json!({"name": "", "description": ""}));
        assert_eq!(body, "# No frontmatter");
    }

    #[test]
    fn github_scoring_scan_and_install_follow_the_collector() {
        let score =
            |full_name: &str, description: &str, stars: f64, forks: f64, topics: &[&str]| {
                score_repo(&RepoSignals {
                    full_name,
                    description,
                    stars,
                    forks,
                    has_license: true,
                    topics,
                })
            };
        assert_eq!(score("openai/codex", "", 0.0, 0.0, &[]), 0.98);
        // Oracle: legacy scoreRepo of the same inputs.
        assert_eq!(
            score(
                "someone/agent-skill.md",
                "Agent skills",
                120.0,
                3.0,
                &["mcp"]
            ),
            0.6584
        );
        assert_eq!(
            score("x/awesome-things", "a curated list", 5000.0, 600.0, &[]),
            0.4024
        );
        let findings = scan_text("run eval (base64 now\napi_key = 'x'");
        assert_eq!(findings.len(), 2);
        assert_eq!(
            findings[0]["pattern"],
            "eval(base64) — dangerous code execution"
        );
        assert_eq!(
            findings[0]["context"],
            "...run eval (base64 now api_key = 'x'..."
        );
        assert_eq!(findings[1]["pattern"], "Hardcoded API key");
        assert_eq!(findings[1]["context"], "...ase64 now api_key = 'x'...");
        assert!(scan_text("plain text").is_empty());
        assert_eq!(infer_category("docker-helper", ""), "devops");
        assert_eq!(infer_category("thing", ""), "imported-github");
        assert_eq!(
            install_path("claude", "lint-review", "", "/home/u").as_deref(),
            Some("/home/u/.claude/skills/software-development")
        );
        assert_eq!(install_path("nowhere", "x", "", "/h"), None);
        assert_eq!(encode_component("a b:>=1"), "a%20b%3A%3E%3D1");
        assert_eq!(utf16_head("héllo", 2), "hé");
    }

    #[test]
    fn plugin_paths_and_route_errors_follow_the_legacy() {
        assert_eq!(
            safe_plugin_path("relative/dir"),
            Err("Path must be absolute")
        );
        assert_eq!(
            safe_plugin_path("/a\0b"),
            Err("Invalid path: contains null bytes")
        );
        let error = route_error(r#"RedRouter API error [404]: {"error":"Plugin 'x' not found"}"#);
        assert_eq!(error.status, Some(404));
        assert_eq!(error.message, "Plugin 'x' not found");
        let error = route_error(
            r#"RedRouter API error [401]: {"error":{"message":"Invalid admin key","type":"control_plane_error"}}"#,
        );
        assert_eq!(error.status, Some(401));
        assert_eq!(error.message, "Invalid admin key");
        assert!(
            serves("plugin_scan")
                && serves("omniroute_skills_list")
                && !serves("omniroute_pool_status")
        );
    }
}
