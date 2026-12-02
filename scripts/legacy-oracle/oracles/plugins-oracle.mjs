// Plugins (src/lib/plugins: the manifest schema and its defaults, the
// semver comparison of install/upgrade, the entry integrity hash and the hook
// registry's blocking and response chains with its rate limit), pinned for
// rust/red-routerd/src/plugins.rs.
//
// The registry runs scripted in-process handlers (what the loader's IPC
// wrappers resolve to) under a fixed clock.
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];

let now = Date.parse("2026-03-04T05:06:07.890Z");
Date.now = () => now;

const { safeValidateManifest } = await import(`${root}src/lib/plugins/manifest.ts`);
const { compareSemver } = await import(`${root}src/lib/plugins/manager.ts`);
const { computeIntegrity } = await import(`${root}src/lib/plugins/loader.ts`);
const hooks = await import(`${root}src/lib/plugins/hooks.ts`);

const base = { name: "demo-plugin", version: "1.2.3" };
const manifestInputs = [
  base,
  {
    ...base,
    description: "Demo",
    author: "Ops",
    license: "Apache-2.0",
    main: "dist/index.mjs",
    source: "marketplace",
    tags: ["a", "b"],
    requires: { omniroute: ">=3.0.0", permissions: ["network", "env"] },
    hooks: { onRequest: true, onResponse: false, onStreamComplete: true },
    skills: [{ name: "s1", description: "d", input: { x: 1 }, output: {} }],
    enabledByDefault: true,
    configSchema: {
      mode: { type: "select", enum: ["a", "b"], default: "a", description: "m" },
      limit: { type: "number", min: 1, max: 10 },
    },
    integrity: "sha256-abc",
    extra: "dropped",
  },
  { ...base, requires: {} },
  { ...base, hooks: {} },
  {},
  { version: "1.0.0" },
  { name: "Demo", version: "1.0.0" },
  { name: "", version: "1.0.0" },
  { name: "a".repeat(101), version: "1.0.0" },
  { name: "a".repeat(100), version: "1.0.0" },
  { name: 5, version: "1.0.0" },
  { name: "demo", version: "1.0" },
  { name: "demo", version: "v1.0.0" },
  { name: "demo", version: 1 },
  { name: "demo", version: "1.0.0-beta" },
  [],
  null,
  "plugin",
  42,
  { ...base, description: "x".repeat(501) },
  { ...base, description: "x".repeat(500) },
  { ...base, author: "x".repeat(201) },
  { ...base, author: null },
  { ...base, license: 3 },
  { ...base, main: false },
  { ...base, source: "remote" },
  { ...base, tags: "a" },
  { ...base, tags: ["a", 1] },
  { ...base, requires: { permissions: ["network", "root"] } },
  { ...base, requires: { permissions: "network" } },
  { ...base, requires: { omniroute: 3 } },
  { ...base, requires: [] },
  { ...base, hooks: { onRequest: "yes" } },
  { ...base, hooks: { onError: 1, onInstall: null } },
  { ...base, hooks: [] },
  { ...base, skills: [{}] },
  { ...base, skills: [{ name: "" }] },
  { ...base, skills: [{ name: "x".repeat(101) }] },
  { ...base, skills: [{ name: "ok", description: "x".repeat(501) }] },
  { ...base, skills: [{ name: "ok", input: [] }] },
  { ...base, skills: [{ name: "ok", output: "x" }] },
  { ...base, skills: {} },
  { ...base, enabledByDefault: "true" },
  { ...base, configSchema: { a: { type: "date" } } },
  { ...base, configSchema: { a: {} } },
  { ...base, configSchema: { a: { type: "number", min: "1", max: null } } },
  { ...base, configSchema: { a: { type: "select", enum: "a" } } },
  { ...base, configSchema: { a: { type: "select", enum: ["a", 2] } } },
  { ...base, configSchema: { a: { type: "string", description: 5 } } },
  { ...base, configSchema: { a: "string" } },
  { ...base, configSchema: [] },
  { ...base, integrity: 5 },
  { ...base, version: "01.2.3" },
  { name: "x-1", version: "10.20.30", hooks: { onRequest: true, onResponse: true, onError: true, onInstall: true, onActivate: true, onDeactivate: true, onUninstall: true, onStreamComplete: true } },
  { name: 7, version: 7, tags: 7, hooks: 7 },
];
const manifests = manifestInputs.map((input) => ({ input, output: safeValidateManifest(input) }));

const semverInputs = [
  ["1.0.0", "1.0.0"],
  ["1.0.1", "1.0.0"],
  ["1.0.0", "1.0.1"],
  ["2.0.0", "1.9.9"],
  ["1.10.0", "1.9.0"],
  ["1.0.0-beta", "1.0.0"],
  ["1.0.0", "0.9"],
  ["1.x.0", "1.0.0"],
  ["", "0.0.0"],
  ["1.2", "1.2.0"],
  ["1.2.3.4", "1.2.3"],
  ["3.0.0-rc.1", "2.9.9"],
];
const semver = semverInputs.map(([a, b]) => ({ a, b, output: compareSemver(a, b) }));

const integrity = ["", "export default {};\n", "héllo ✓", "a".repeat(1000)].map((source) => ({ source, output: computeIntegrity(source) }));

// Blocking chain: each case registers handlers (in order) that return the
// scripted results; a "throw" result throws. The payload each handler saw
// and the final answer are recorded.
const blockingCases = [
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [null] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [{ body: { a: 2 } }, { metadata: { x: 1 } }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: { seed: true } }, results: [{ metadata: { x: 1 } }, { metadata: { y: 2, x: 3 } }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [{ blocked: true }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [{ body: { a: 5 } }, { blocked: true, response: { error: "no" }, metadata: { why: "x" } }, { body: { never: true } }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [{ blocked: false, body: null }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: ["throw", { body: "after" }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: ["text", 5, [1, 2], { metadata: null }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [{ blocked: true, body: { b: 1 } }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p", metadata: {} }, results: [{ blocked: 0, body: { c: 1 } }] },
  { ctx: { requestId: "r1", body: { a: 1 }, model: "m", provider: "p" }, results: [{ metadata: { z: 1 } }] },
];
const blocking = [];
for (const testCase of blockingCases) {
  hooks.resetHooks();
  const seen = [];
  testCase.results.forEach((result, index) => {
    hooks.registerHook("onRequest", `p${index}`, async (payload) => {
      seen.push(JSON.parse(JSON.stringify(payload)));
      if (result === "throw") throw new Error("boom");
      return result;
    });
  });
  const output = await hooks.emitHookBlocking("onRequest", testCase.ctx);
  blocking.push({ ...testCase, seen, output: JSON.parse(JSON.stringify(output)) });
}

const responseCases = [
  { response: { status: 200, data: { id: 1 } }, results: [] },
  { response: { status: 200, data: { id: 1 } }, results: [{ response: { status: 200, data: { id: 2 } } }, null] },
  { response: { status: 200, streamed: true }, results: ["throw", { other: 1 }, { response: null }] },
];
const responses = [];
for (const testCase of responseCases) {
  hooks.resetHooks();
  const seen = [];
  testCase.results.forEach((result, index) => {
    hooks.registerHook("onResponse", `p${index}`, async (payload) => {
      seen.push(JSON.parse(JSON.stringify(payload)));
      if (result === "throw") throw new Error("boom");
      return result;
    });
  });
  const ctx = { requestId: "r2", body: {}, model: "m", provider: "p", metadata: {} };
  const output = await hooks.runOnResponse(ctx, testCase.response);
  responses.push({ ...testCase, seen, output: output === undefined ? null : output });
}

// Rate limit: 100 calls per plugin per second window.
hooks.resetHooks();
let calls = 0;
hooks.registerHook("onActivate", "busy", () => {
  calls++;
});
const rate = [];
for (let i = 0; i < 105; i++) await hooks.emitHook("onActivate", {});
rate.push({ at: 0, calls });
now += 999;
await hooks.emitHook("onActivate", {});
rate.push({ at: 999, calls });
now += 1;
await hooks.emitHook("onActivate", {});
rate.push({ at: 1000, calls });

writeFileSync(out, `${JSON.stringify({ manifests, semver, integrity, blocking, responses, rate }, null, 1)}\n`);
