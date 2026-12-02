import { describe, expect, it } from "vitest";
import {
  parseModelList,
  settingsSectionFromPath,
  strategiesValue,
} from "../../../rust-dashboard/Settings";
import { setupSteps, type SetupInput } from "../../../rust-dashboard/Setup";
import type { RustClientKey, RustCombo, RustProvider } from "../../../rust-dashboard/api/browserClient";

describe("Rust settings page", () => {
  it.each([
    ["/dashboard/settings", "prompts"],
    ["/system/settings/prompts", "prompts"],
    ["/dashboard/settings/cache", "cache"],
    ["/dashboard/settings/advanced", "requests"],
    ["/system/settings/ai/", "ai"],
    ["/dashboard/settings/routing?tab=x", "routing"],
  ])("opens %s on the %s section", (path, section) => {
    expect(settingsSectionFromPath(path)).toBe(section);
  });

  it("parses model lists from lines and commas without duplicates", () => {
    expect(parseModelList(" gpt-5 \n\n gpt-5-codex, gpt-5 ,")).toEqual(["gpt-5", "gpt-5-codex"]);
  });

  it("builds the provider_strategies value the daemon validates", () => {
    expect(
      strategiesValue("round-robin", "5", [
        { provider: " openai ", strategy: "least-used", limit: "" },
        { provider: "anthropic", strategy: "", limit: "2" },
        { provider: " ", strategy: "random", limit: "" },
      ])
    ).toEqual({
      default: { strategy: "round-robin", sticky_round_robin_limit: 5 },
      providers: {
        openai: { strategy: "least-used" },
        anthropic: { sticky_round_robin_limit: 2 },
      },
    });
    expect(strategiesValue("", "", [])).toEqual({ default: {}, providers: {} });
  });
});

function provider(patch: Partial<RustProvider>): RustProvider {
  return {
    id: "p1",
    tenant_id: "red",
    provider: "openai",
    upstream_url: "https://api.openai.com/v1",
    enabled: true,
    revision: "1",
    has_credential: true,
    rate_limit_scope: "auto",
    auth_scheme: "auto",
    label: "OpenAI",
    credential_expired: false,
    credential_type: "static",
    refreshable: false,
    reauth_required: false,
    ...patch,
  };
}

const empty: SetupInput = { ready: true, providers: [], keys: [], combos: [], auth: null };

describe("Rust setup checklist", () => {
  it("asks for a provider and a key on a fresh gateway", () => {
    const steps = setupSteps(empty);
    expect(steps.map((step) => [step.id, step.state])).toEqual([
      ["gateway", "done"],
      ["providers", "todo"],
      ["keys", "todo"],
      ["combos", "optional"],
      ["sign-in", "optional"],
      ["test", "optional"],
      ["endpoint", "optional"],
    ]);
  });

  it("flags accounts that need sign-in and counts usable ones", () => {
    const steps = setupSteps({
      ...empty,
      ready: false,
      providers: [provider({}), provider({ id: "p2", reauth_required: true }), provider({ id: "p3", enabled: false })],
      keys: [{ enabled: true } as RustClientKey, { enabled: false } as RustClientKey],
      combos: [{ enabled: true } as RustCombo],
      auth: { backend: "rust", control_plane_enabled: true, oidc_browser_login: true, password_login: true },
    });
    const byId = Object.fromEntries(steps.map((step) => [step.id, step]));
    expect(byId.gateway.state).toBe("attention");
    expect(byId.providers.state).toBe("attention");
    expect(byId.providers.detail).toBe("1 account can serve requests; 1 account needs sign-in again.");
    expect(byId.keys).toMatchObject({ state: "done", detail: "1 enabled key can call the gateway." });
    expect(byId.combos.state).toBe("done");
    expect(byId["sign-in"].state).toBe("done");
    expect(byId.test.state).toBe("todo");
  });
});
