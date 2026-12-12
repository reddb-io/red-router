//! The same repository-pinned files served by MCP and REST. A caller only
//! selects an exact catalogue ID. Never resolve a path, symlink or URL
//! supplied at request time, even when the daemon runs outside the checkout.

macro_rules! agent_documents {
    ($($id:literal),+ $(,)?) => {
        pub(super) fn markdown(id: &str) -> Option<&'static str> {
            match id {
                $($id => Some(include_str!(concat!("../../../skills/", $id, "/SKILL.md"))),)+
                _ => None,
            }
        }
    };
}

agent_documents!(
    "red-router-auth",
    "red-router-providers",
    "red-router-models",
    "red-router-combos-routing",
    "red-router-api-keys",
    "red-router-usage-logs",
    "red-router-budget",
    "red-router-settings",
    "red-router-proxies",
    "red-router-cache",
    "red-router-compression",
    "red-router-context-rtk",
    "red-router-resilience",
    "red-router-cli-tools",
    "red-router-tunnels",
    "red-router-sync-cloud",
    "red-router-db-backups",
    "red-router-webhooks",
    "red-router-mcp",
    "red-router-agents-a2a",
    "red-router-version-manager",
    "red-router-inference",
    "cli-serve",
    "cli-health",
    "cli-providers",
    "cli-keys",
    "cli-models",
    "cli-chat",
    "cli-routing",
    "cli-resilience",
    "cli-compression",
    "cli-contexts",
    "cli-cost-usage",
    "cli-mcp",
    "cli-a2a",
    "cli-tunnel",
    "cli-backup-sync",
    "cli-policy-audit",
    "cli-batches",
    "cli-eval",
    "cli-plugins-skills",
    "cli-setup",
    "cli-skill-collector",
    "config-codex-cli",
    "red-router-github-skills",
    "ponytail",
    "red-router",
    "red-router-chat",
    "red-router-image",
    "red-router-tts",
    "red-router-stt",
    "red-router-embeddings",
    "red-router-video",
    "red-router-web-search",
    "red-router-web-fetch",
);
