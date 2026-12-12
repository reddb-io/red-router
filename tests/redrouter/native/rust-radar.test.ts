import assert from "node:assert/strict";
import test from "node:test";
import {
  createRadarApi,
  externalLink,
  feeds,
  matchesModel,
  validSupporterKey,
} from "../../../rust-dashboard/api/radar.ts";

const flag = "/api/settings/feature-flags";
const key = "omr_" + "a".repeat(40);

test("Radar reads the effective flag first and never triggers a referral refresh on load", async () => {
  const paths: string[] = [];
  let enabled = false;
  const api = createRadarApi(async (path, init) => {
    assert.equal(init?.method ?? "GET", "GET");
    paths.push(path);
    if (path === flag)
      return { flags: [{ key: "RADAR_ENABLED", effectiveValue: enabled ? "yes" : "false" }] };
    if (path === "/api/radar/settings")
      return {
        optIn: true,
        hasSupporterKey: true,
        supporterKeyMasked: key,
        supporterKey: key,
        contributorClaimUrl: "https://user:secret@example.invalid",
        supporterPlansUrl: "https://example.invalid/plans",
      };
    if (path === "/api/radar/status")
      return {
        feeds: Object.fromEntries(feeds.map((name) => [name, { available: false }])),
      };
    if (path === "/api/radar/catalog") return { entries: [] };
    if (path === "/api/radar/local-model-state") return { states: [] };
    throw new Error("unexpected feed request: " + path);
  });
  assert.deepEqual(await api.read(), { enabled: false });
  assert.deepEqual(paths, [flag]);
  enabled = true;
  const view = await api.read();
  assert.ok(view.enabled);
  assert.equal(view.settings.supporterKeyMasked, null);
  assert.equal(view.settings.contributorClaimUrl, null);
  assert.equal(view.settings.supporterPlansUrl, "https://example.invalid/plans");
  assert.equal(JSON.stringify(view).includes(key), false);
  assert.equal(paths.includes("/api/radar/referrals"), false);
});

test("Radar feature, downloads and the encrypted key are independent writes", async () => {
  const calls: { path: string; method: string | undefined; input: unknown }[] = [];
  const api = createRadarApi(async (path, init) => {
    calls.push({
      path,
      method: init?.method,
      input: init?.body ? JSON.parse(String(init.body)) : null,
    });
    return { ok: true };
  });
  for (const invalid of ["omr_abc", key.toUpperCase(), " " + key, key + "0"]) {
    assert.equal(validSupporterKey(invalid), false);
    await assert.rejects(api.settings({ supporterKey: invalid }));
  }
  assert.equal(calls.length, 0);
  await api.setFeature(true);
  await api.settings({ optIn: true });
  await api.settings({ supporterKey: key });
  await api.settings({ supporterKey: null });
  assert.deepEqual(calls, [
    { path: flag, method: "PUT", input: { key: "RADAR_ENABLED", value: "true" } },
    { path: "/api/radar/settings", method: "POST", input: { optIn: true } },
    { path: "/api/radar/settings", method: "POST", input: { supporterKey: key } },
    { path: "/api/radar/settings", method: "POST", input: { supporterKey: null } },
  ]);
});

test("Radar model edits preserve the original ID and keep tombstones separate", async () => {
  const id = { provider: "p", modelId: "org/model:free+A?b&c" };
  const model = { ...id, displayName: "Old alias", familyId: "reasoning", monthlyTokens: 123 };
  assert.ok(matchesModel(model, " alias  REASONING p/org "));
  assert.equal(matchesModel(model, "other"), false);
  const calls: unknown[] = [];
  const api = createRadarApi(async (path, init) => {
    calls.push([path, init?.method, init?.body && JSON.parse(String(init.body))]);
    return { states: [] };
  });
  await api.edit(model, "  New alias  ", false);
  await api.hide(model, true);
  await api.hide(model, false);
  await api.reset(model);
  assert.deepEqual(calls, [
    ["/api/radar/local-model-state", "PATCH", { ...id, displayName: "New alias", enabled: false }],
    ["/api/radar/local-model-state", "PUT", { ...id, tombstoned: true }],
    ["/api/radar/local-model-state", "PUT", { ...id, tombstoned: false }],
    [
      "/api/radar/local-model-state?provider=p&modelId=org%2Fmodel%3Afree%2BA%3Fb%26c",
      "DELETE",
      undefined,
    ],
  ]);
});

test("Radar aggregate sync sends no server override and reports partial failures without leaking reasons", async () => {
  const api = createRadarApi(async (path, init) => {
    assert.equal(path, "/api/radar/sync-all");
    assert.equal(init?.method, "POST");
    assert.equal(init?.body, "{}");
    return {
      catalog: { status: "updated" },
      referrals: { status: "invalid_signature" },
      offers: { status: "error", reason: key },
      intel: { status: "no_key" },
    };
  });
  const results = await api.sync("all");
  assert.deepEqual(
    results.filter((result) => result.failed).map((result) => result.feed),
    ["referrals", "offers"]
  );
  assert.equal(JSON.stringify(results).includes(key), false);
  for (const link of [
    "javascript:alert(1)",
    "//example.invalid",
    "http://example.invalid",
    "https://user@example.invalid",
  ]) {
    assert.equal(externalLink(link), null);
  }
});
