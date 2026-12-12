import { describe, expect, it } from "vitest";
import { resolveSpaPage, spaPageRoutes } from "../../../rust-dashboard/routes";

describe("Rust SPA route compatibility", () => {
  it("owns a unique canonical route for every Rust dashboard surface", () => {
    expect(spaPageRoutes.map((page) => page.id)).toHaveLength(43);
    expect(new Set(spaPageRoutes.map((page) => page.id)).size).toBe(spaPageRoutes.length);
    expect(new Set(spaPageRoutes.map((page) => page.path)).size).toBe(spaPageRoutes.length);
  });

  it.each([
    ["/", "overview"],
    ["/home", "overview"],
    ["/proxy/endpoint", "endpoints"],
    ["/dashboard/api-endpoints", "api-endpoints"],
    ["/dashboard/agent-skills", "agent-skills"],
    ["/dashboard/radar", "radar"],
    ["/dashboard/cache", "settings"],
    ["/dashboard/analytics/route-trace", "route-trace"],
    ["/dashboard/settings/feature-flags", "feature-flags"],
    ["/system/settings/feature-flags", "feature-flags"],
    ["/tools/playground", "playground"],
    ["/dashboard/batch", "batches"],
    ["/dashboard/batch/files", "files"],
    ["/observe/health/runtime", "overview"],
    ["/proxy/providers/openrouter-main", "providers"],
    ["/dashboard/resilience/connections", "resilience"],
    ["/proxy/models", "models"],
    ["/proxy/combos/agent-route", "combos"],
    ["/optimize/token-saver", "compression"],
    ["/dashboard/context/session-dedup", "compression"],
    ["/proxy/keys/routing", "keys"],
    ["/observe/costs/quota-share", "quota-share"],
    ["/dashboard/costs/budget", "budgets"],
    ["/dashboard/costs/pricing", "pricing"],
    ["/dashboard/settings/pricing", "pricing"],
    ["/observe/log-export", "usage-sinks"],
    ["/observe/webhooks", "webhooks"],
    ["/dashboard/webhooks", "webhooks"],
    ["/dashboard/settings/guardrails", "guardrails"],
    ["/dashboard/memory", "memory"],
    ["/dashboard/a2a", "a2a"],
    ["/agents/acp-agents", "acp-agents"],
    ["/agents/conductor", "conductor"],
    ["/agents/cloud-agents", "cloud-agents"],
    ["/agents/plugins", "plugins"],
    ["/agents/orchestration", "orchestration"],
    ["/observe/costs", "usage"],
    ["/observe/logs", "request-log"],
    ["/dashboard/logs", "request-log"],
    ["/dashboard/skills", "skills"],
    ["/observe/logs/activity", "usage"],
    ["/system/organizations", "organizations"],
    ["/dashboard/mcp", "mcp"],
    ["/dashboard/audit/mcp", "mcp"],
    ["/observe/audit/mcp", "mcp"],
    ["/system/settings/security", "oidc"],
    ["/system/settings/access-tokens", "access-tokens"],
    ["/dashboard/settings/access-tokens", "access-tokens"],
    ["/dashboard/relay", "relay"],
    ["/proxy/relay", "relay"],
    ["/system/proxy", "proxies"],
    ["/dashboard/system/proxy", "proxies"],
    ["/dashboard/settings", "settings"],
    ["/system/settings", "settings"],
    ["/dashboard/settings/prompts", "settings"],
    ["/system/settings/routing", "settings"],
    ["/dashboard/settings/resilience", "resilience"],
    ["/dashboard/setup", "setup"],
    ["/dashboard/onboarding", "setup"],
    ["/home/setup", "setup"],
    ["/dashboard/translator", "translator"],
    ["/tools/translator", "translator"],
    ["/dashboard/media-providers", "playground"],
    ["/dashboard/media-providers/image/openai", "playground"],
  ])("resolves %s to the consolidated %s surface", (path, expected) => {
    expect(resolveSpaPage(path)?.id).toBe(expected);
  });

  it("does not pretend unsupported product areas have been ported", () => {
    expect(resolveSpaPage("/optimize/token-saver/engines/caveman")).toBeNull();
    expect(resolveSpaPage("/agents/mcp")).toBeNull();
    expect(resolveSpaPage("/dashboard/settings/general")).toBeNull();
    expect(resolveSpaPage("/api/not-real")).toBeNull();
  });
});
