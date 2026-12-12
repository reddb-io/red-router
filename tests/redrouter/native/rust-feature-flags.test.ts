import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import {
  clearFlags,
  editAlias,
  editFlag,
  editVisibility,
  parseBlocked,
  readAliases,
  readFeaturePanel,
  readMetrics,
  readSettings,
} from "../../../rust-dashboard/api/featureFlags.ts";

const original = ["fetch", "window", "document"].map(
  (key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)] as const
);
afterEach(() => {
  for (const [key, descriptor] of original) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor);
    else Reflect.deleteProperty(globalThis, key);
  }
});

type Call = { path: string; method: string; body?: unknown };
function mockBrowser(handler: (call: Call) => unknown, cookie = "redrouter_admin_csrf=local-test") {
  const calls: Call[] = [];
  Object.defineProperty(globalThis, "window", {
    value: { location: { origin: "http://127.0.0.1" } },
    configurable: true,
  });
  Object.defineProperty(globalThis, "document", { value: { cookie }, configurable: true });
  globalThis.fetch = async (path, options) => {
    assert.equal(options?.credentials, "same-origin");
    assert.equal(options?.mode, "same-origin");
    assert.equal(options?.redirect, "error");
    assert.equal(new Headers(options?.headers).get("x-red-router-csrf"), "local-test");
    const call = {
      path: String(path),
      method: options?.method ?? "GET",
      body: typeof options?.body === "string" ? JSON.parse(options.body) : undefined,
    };
    calls.push(call);
    const result = handler(call);
    return result instanceof Response ? result : Response.json(result);
  };
  return calls;
}

const flags = "/api/settings/feature-flags";
const settings = "/api/admin/global-settings";

test("Rust feature flags preserve effective provenance and keep unrelated admin data out of state", async () => {
  mockBrowser(({ path }) => {
    if (path === settings)
      return {
        global_settings: {
          feature_flags: { EXPOSE_CC_DISCOVERY_ALIASES: "false" },
          cc_discovery_aliases: { "provider:team": "on", "model:team/vendor/id": "off" },
          custom_system_prompt: "private value",
        },
      };
    assert.equal(path, flags);
    return {
      flags: [
        {
          key: "EXPOSE_CC_DISCOVERY_ALIASES",
          type: "boolean",
          label: "Claude Code",
          description: "Discovery",
          effectiveValue: "true",
          defaultValue: "false",
          source: "env",
          requiresRestart: false,
          enumValues: null,
        },
      ],
    };
  });
  const panel = await readFeaturePanel();
  assert.equal(panel.flags[0].source, "env");
  assert.equal(panel.overrides.EXPOSE_CC_DISCOVERY_ALIASES, "false");
  assert.deepEqual(panel.providers, ["team"]);
  assert.deepEqual(panel.visibility, {
    hide_paid_models: false,
    hide_auto_combos: false,
    blocked_providers: [],
  });
  assert.doesNotMatch(JSON.stringify(panel), /private value/);
});

test("flag edits send strings, a targeted reset omits value, and bulk clear uses DELETE", async () => {
  const key = "MODELS_CATALOG_PREFIX_MODE";
  const calls = mockBrowser(({ path, method, body }) => {
    if (path === settings) return { global_settings: { feature_flags: { [key]: "alias" } } };
    assert.equal(path, flags);
    if (method === "DELETE") return { cleared: 1 };
    const value = (body as { value?: string }).value;
    return {
      key,
      source: value ? "db" : "default",
      effectiveValue: value ?? "dual",
      requiresRestart: false,
    };
  });
  await editFlag(key, "alias", "canonical");
  assert.equal((await editFlag(key, "alias")).source, "default");
  assert.equal(await clearFlags({ [key]: "alias" }), 1);
  assert.deepEqual(
    calls.filter((call) => call.path === flags),
    [
      { path: flags, method: "PUT", body: { key, value: "canonical" } },
      { path: flags, method: "PUT", body: { key } },
      { path: flags, method: "DELETE", body: undefined },
    ]
  );
});

test("catalog changes write one raw setting and refuse stale drafts before any write", async () => {
  const calls = mockBrowser(({ path, body }) => {
    if (path === settings)
      return {
        global_settings: { blocked_providers: ["other"], feature_flags: { RADAR_ENABLED: "true" } },
      };
    assert.equal(path, settings + "/blocked_providers");
    return { key: "blocked_providers", value: body };
  });
  await assert.rejects(editVisibility("blocked_providers", [], ["old"]), /another session/);
  await assert.rejects(editFlag("RADAR_ENABLED", undefined, "false"), /another session/);
  await assert.rejects(clearFlags({}), /another session/);
  assert.ok(calls.every((call) => call.method === "GET"));
  const next = parseBlocked("  zed\nabc\nzed\n");
  assert.deepEqual(next, ["abc", "zed"]);
  await editVisibility("blocked_providers", ["other"], next);
  assert.deepEqual(calls.at(-1)?.body, next);
});

test("CC overrides round-trip nested model IDs and send explicit null to inherit", async () => {
  const model = "vendor/family/model";
  const endpoint = "/api/providers/team%20A/cc-alias";
  let stored: Record<string, string> = { [model]: "off" };
  const calls = mockBrowser(({ path, method }) => {
    if (path === "/api/settings/cc-discovery-metrics") {
      return { aliasRequests: 9, discoveryHits: 4, byModel: { [model]: 9 } };
    }
    assert.equal(path, endpoint);
    if (method === "PUT") {
      stored = {};
      return { success: true };
    }
    return { provider: "on", models: stored };
  });
  await assert.rejects(editAlias("team A", model, "on", null), /another session/);
  assert.equal((await editAlias("team A", model, "off", null)).provider, "on");
  assert.deepEqual(
    calls.filter((call) => call.method === "PUT"),
    [
      {
        path: endpoint,
        method: "PUT",
        body: { scope: "model", modelId: model, value: null },
      },
    ]
  );
  assert.equal((await readMetrics()).byModel[model], 9);
});

test("feature settings refuse unauthenticated reads, malformed responses and invalid provider paths", async () => {
  const calls = mockBrowser(() => ({}), "");
  await assert.rejects(readSettings(), /session is unavailable/);
  await assert.rejects(readAliases("../admin"), /provider ID/);
  await assert.rejects(readAliases(".."), /provider ID/);
  assert.equal(calls.length, 0);
  mockBrowser(() => ({ global_settings: { blocked_providers: [1] } }));
  await assert.rejects(readSettings(), /Invalid catalog/);
  await assert.rejects(readMetrics(), /Invalid Claude Code/);
  mockBrowser(() => Response.json({ error: "Unauthorized" }, { status: 401 }));
  await assert.rejects(readSettings(), /Unauthorized/);
});
