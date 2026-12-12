export type SpaPageId =
  | "overview"
  | "endpoints"
  | "api-endpoints"
  | "radar"
  | "feature-flags"
  | "agent-skills"
  | "route-trace"
  | "mcp"
  | "playground"
  | "batches"
  | "files"
  | "providers"
  | "resilience"
  | "models"
  | "combos"
  | "compression"
  | "keys"
  | "budgets"
  | "pricing"
  | "quota-share"
  | "usage-sinks"
  | "webhooks"
  | "usage"
  | "request-log"
  | "legacy-usage"
  | "organizations"
  | "audit"
  | "guardrails"
  | "memory"
  | "a2a"
  | "acp-agents"
  | "conductor"
  | "cloud-agents"
  | "plugins"
  | "orchestration"
  | "oidc"
  | "access-tokens"
  | "relay"
  | "proxies"
  | "settings"
  | "setup"
  | "translator"
  | "skills";

export interface SpaPageRoute {
  id: SpaPageId;
  path: string;
  label: string;
  aliases?: readonly string[];
  prefixes?: readonly string[];
}

export const spaPageRoutes: readonly SpaPageRoute[] = [
  {
    id: "overview",
    path: "/dashboard",
    label: "Overview",
    aliases: [
      "/",
      "/home",
      "/dashboard/health",
      "/dashboard/runtime",
      "/dashboard/provider-stats",
      "/observe/health",
      "/observe/health/runtime",
      "/home/analytics",
    ],
  },
  {
    id: "endpoints",
    path: "/dashboard/endpoint",
    label: "Endpoint",
    aliases: ["/proxy/endpoint"],
  },
  {
    id: "api-endpoints",
    path: "/dashboard/api-endpoints",
    label: "API endpoints",
  },
  {
    id: "radar",
    path: "/dashboard/radar",
    label: "Radar",
  },
  {
    id: "agent-skills",
    path: "/dashboard/agent-skills",
    label: "Agent skills",
  },
  {
    id: "feature-flags",
    path: "/dashboard/settings/feature-flags",
    label: "Feature flags",
    aliases: ["/system/settings/feature-flags"],
  },
  {
    id: "route-trace",
    path: "/dashboard/analytics/route-trace",
    label: "Route trace",
  },
  {
    id: "mcp",
    path: "/dashboard/mcp",
    label: "MCP",
    aliases: ["/dashboard/audit/mcp", "/observe/audit/mcp"],
  },
  {
    id: "playground",
    path: "/dashboard/playground",
    label: "Playground",
    aliases: ["/tools/playground", "/dashboard/media-providers"],
    prefixes: ["/dashboard/media-providers/"],
  },
  {
    id: "batches",
    path: "/dashboard/batch",
    label: "Batches",
  },
  {
    id: "files",
    path: "/dashboard/batch/files",
    label: "Files",
  },
  {
    id: "providers",
    path: "/dashboard/providers",
    label: "Providers",
    aliases: ["/proxy/providers"],
    prefixes: ["/dashboard/providers/", "/proxy/providers/"],
  },
  {
    id: "resilience",
    path: "/dashboard/provider-resilience",
    label: "Resilience",
    aliases: [
      "/dashboard/resilience/connections",
      "/dashboard/settings/resilience",
      "/dashboard/limits",
      "/dashboard/quota",
      "/observe/health/connections",
      "/observe/costs/quota",
    ],
  },
  {
    id: "models",
    path: "/dashboard/model-catalog",
    label: "Models",
    aliases: ["/dashboard/models", "/dashboard/discovery", "/proxy/models", "/tools/discovery"],
  },
  {
    id: "combos",
    path: "/dashboard/combos",
    label: "Combos",
    aliases: ["/dashboard/auto-combo", "/dashboard/radar/combos", "/proxy/combos"],
    prefixes: ["/dashboard/combos/", "/proxy/combos/"],
  },
  {
    id: "compression",
    path: "/dashboard/compression",
    label: "Compression",
    aliases: [
      "/dashboard/context",
      "/dashboard/context/settings",
      "/dashboard/context/lite",
      "/dashboard/context/session-dedup",
      "/dashboard/compression/exclusions",
      "/optimize/token-saver",
      "/optimize/token-saver/engines/lite",
      "/optimize/token-saver/engines/session-dedup",
    ],
  },
  {
    id: "keys",
    path: "/dashboard/api-manager",
    label: "API keys",
    aliases: ["/dashboard/api-manager/routing", "/proxy/keys", "/proxy/keys/routing"],
  },
  {
    id: "budgets",
    path: "/dashboard/budgets",
    label: "Budgets",
    aliases: ["/dashboard/costs/budget", "/observe/costs/budget"],
  },
  {
    id: "pricing",
    path: "/dashboard/costs/pricing",
    label: "Pricing",
    aliases: ["/dashboard/settings/pricing", "/observe/costs/pricing"],
  },
  {
    id: "quota-share",
    path: "/dashboard/costs/quota-share",
    label: "Quota sharing",
    aliases: ["/observe/costs/quota-share"],
  },
  {
    id: "usage-sinks",
    path: "/dashboard/usage-sinks",
    label: "Usage destinations",
    aliases: ["/dashboard/log-export", "/observe/log-export"],
  },
  {
    id: "webhooks",
    path: "/dashboard/webhooks",
    label: "Webhooks",
    aliases: ["/observe/webhooks"],
  },
  {
    id: "usage",
    path: "/dashboard/usage",
    label: "Usage report",
    aliases: [
      "/dashboard/costs",
      "/dashboard/analytics",
      "/dashboard/activity",
      "/dashboard/logs/activity",
      "/observe/costs",
      "/observe/logs/activity",
    ],
  },
  {
    id: "request-log",
    path: "/dashboard/request-log",
    label: "Request log",
    aliases: ["/dashboard/logs", "/observe/logs"],
  },
  {
    id: "legacy-usage",
    path: "/dashboard/legacy-usage",
    label: "Usage history",
    aliases: ["/observe/logs/history"],
  },
  {
    id: "organizations",
    path: "/dashboard/organizations",
    label: "Organizations",
    aliases: [
      "/dashboard/tenants",
      "/dashboard/users",
      "/dashboard/roles",
      "/system/organizations",
      "/system/users",
      "/system/roles",
    ],
  },
  {
    id: "audit",
    path: "/dashboard/audit",
    label: "Audit log",
    aliases: ["/observe/audit"],
    prefixes: ["/dashboard/audit/", "/observe/audit/"],
  },
  {
    id: "guardrails",
    path: "/dashboard/guardrails",
    label: "Guardrails",
    aliases: ["/dashboard/settings/guardrails"],
  },
  {
    id: "memory",
    path: "/dashboard/memory",
    label: "Memory",
  },
  {
    id: "a2a",
    path: "/dashboard/a2a",
    label: "A2A",
  },
  {
    id: "acp-agents",
    path: "/dashboard/acp-agents",
    label: "ACP agents",
    aliases: ["/agents/acp-agents"],
  },
  {
    id: "conductor",
    path: "/dashboard/conductor",
    label: "Conductor",
    aliases: ["/agents/conductor"],
  },
  {
    id: "cloud-agents",
    path: "/dashboard/cloud-agents",
    label: "Cloud agents",
    aliases: ["/agents/cloud-agents"],
  },
  {
    id: "plugins",
    path: "/dashboard/plugins",
    label: "Plugins",
    aliases: ["/agents/plugins"],
  },
  {
    id: "orchestration",
    path: "/dashboard/orchestration",
    label: "Orchestration",
    aliases: ["/agents/orchestration"],
  },
  {
    id: "oidc",
    path: "/dashboard/oidc",
    label: "Single sign-on",
    aliases: ["/dashboard/settings/security", "/system/settings/security", "/system/settings/oidc"],
  },
  {
    id: "access-tokens",
    path: "/dashboard/settings/access-tokens",
    label: "CLI access tokens",
    aliases: ["/system/settings/access-tokens"],
  },
  {
    id: "relay",
    path: "/dashboard/relay",
    label: "Relay",
    aliases: ["/proxy/relay"],
  },
  {
    id: "proxies",
    path: "/dashboard/system/proxy",
    label: "Outbound proxies",
    aliases: ["/system/proxy", "/dashboard/settings/proxy", "/system/settings/proxy"],
  },
  {
    id: "settings",
    path: "/dashboard/settings",
    label: "Settings",
    aliases: [
      "/system/settings",
      "/dashboard/settings/prompts",
      "/dashboard/settings/cache",
      "/dashboard/cache",
      "/dashboard/settings/advanced",
      "/dashboard/settings/ai",
      "/dashboard/settings/routing",
      "/system/settings/prompts",
      "/system/settings/cache",
      "/system/settings/advanced",
      "/system/settings/ai",
      "/system/settings/routing",
    ],
  },
  {
    id: "setup",
    path: "/dashboard/setup",
    label: "Setup",
    aliases: ["/dashboard/onboarding", "/home/setup"],
  },
  {
    id: "translator",
    path: "/dashboard/translator",
    label: "Translator",
    aliases: ["/tools/translator"],
  },
  {
    id: "skills",
    path: "/dashboard/skills",
    label: "Skills",
  },
] as const;

function normalizePath(path: string): string {
  const value = path.split(/[?#]/, 1)[0]?.replace(/\/+$/, "") || "/";
  return value.startsWith("/") ? value : `/${value}`;
}

export function resolveSpaPage(path: string): SpaPageRoute | null {
  const normalized = normalizePath(path);
  return (
    spaPageRoutes.find(
      (page) =>
        page.path === normalized ||
        page.aliases?.includes(normalized) ||
        page.prefixes?.some((prefix) => normalized.startsWith(prefix))
    ) ?? null
  );
}
