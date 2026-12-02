// The A2A report skills (src/lib/a2a/skills/{costAnalysis,healthReport,
// quotaManagement,providerDiscovery,listCapabilities}.ts), pinned for
// rust/red-routerd/src/a2a_skills.rs, plus the data the native port needs:
// the provider capability table (AI_PROVIDERS, the capability id sets and
// the provider registry's model counts) and the agent skills catalog.
//
// The skills fetch the legacy HTTP APIs; they are transpiled from source with
// their imports replaced by the real helper modules (loaded through the
// hooks) and run against stubbed answers and a fixed clock.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const ts = (await import("typescript")).default;
const read = (relative) => readFileSync(fileURLToPath(`${root}${relative}`), "utf8").replace(/\r\n/g, "\n");

const providers = await import(`${root}src/shared/constants/providers.ts`);
const { REGISTRY } = await import(`${root}open-sse/config/providerRegistry.ts`);
const { formatCost } = await import(`${root}src/shared/utils/formatting.ts`);
const { toNumber } = await import(`${root}src/shared/utils/numeric.ts`);
const { normalizeQuotaResponse } = await import(`${root}src/shared/contracts/quota.ts`);
const catalogModule = await import(`${root}src/lib/agentSkills/catalog.ts`);

const FIXED = Date.parse("2026-03-04T05:06:07.890Z");
class FixedDate extends Date {
  constructor(...args) {
    if (args.length === 0) super(FIXED);
    else super(...args);
  }
  static now() {
    return FIXED;
  }
}

function load(relative, scope, extra = "") {
  let source = read(relative);
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  const names = Object.keys(scope);
  new Function("exports", "Date", ...names, `${js}\n${extra}`)(exports, FixedDate, ...names.map((name) => scope[name]));
  return exports;
}

const clean = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));
const fetchFrom = (answers) => async (url) => {
  const path = new URL(url).pathname;
  const answer = answers[path];
  if (answer === undefined) throw new Error(`unexpected fetch ${url}`);
  if (answer === "fail") return { ok: false, status: 503, text: async () => "down", json: async () => ({}) };
  return { ok: true, status: 200, json: async () => answer };
};
const resolveOmniRouteBaseUrl = () => "http://gateway.test";
const task = (content, metadata) => ({ input: { skill: "x", messages: [{ role: "user", content }], metadata } });
async function run(fn) {
  try {
    return clean(await fn());
  } catch (error) {
    return { error: error.message };
  }
}

// ── cost analysis ────────────────────────────────────────────────────────────
const cost = [];
for (const [content, metadata, analytics] of [
  ["How much this week?", undefined, { summary: { totalCost: 12.3456, totalRequests: 1234, fallbackRatePct: 12.5 }, byProvider: { openai: { requests: 1000, cost: 10.5, tokens: 5000, completionTokens: 7 }, anthropic: { count: 200, totalCost: 1.8 }, groq: { totalRequests: "34", cost: "0.0456" } }, byModel: { "gpt-x": { requests: 900, cost: 9 }, "claude-y": { requests: 300, cost: 3.3456, promptTokens: 10, completionTokens: 20 } } }],
  ["today please", undefined, { summary: {}, byProvider: {}, byModel: {} }],
  ["quarter view", { range: "custom" }, { summary: { totalCost: 0.004, requests: 3, fallbackRatePct: 0 }, byProvider: { a: { requests: 3, cost: 0.004 } }, byModel: [] }],
  ["year to date", undefined, { summary: { totalCost: 0.5 } }],
  ["last 90d", undefined, "fail"],
  ["", { range: "  " }, { summary: { totalCost: 1000000.126, totalRequests: 1234567 }, byProvider: { big: { requests: 1234567, cost: 1000000.126 } } }],
]) {
  const answers = { "/api/usage/analytics": analytics };
  const skill = load("src/lib/a2a/skills/costAnalysis.ts", { fetch: fetchFrom(answers), resolveOmniRouteBaseUrl, formatCost, toNumber });
  cost.push([content, metadata ?? null, analytics, await run(() => skill.executeCostAnalysis(task(content, metadata)))]);
}

// ── health report ────────────────────────────────────────────────────────────
const health = [];
for (const [health_, telemetry] of [
  [{ status: "healthy", providerHealth: { openai: { state: "CLOSED", failures: 0 }, groq: { state: "OPEN", failures: 5, retryAfterMs: 12_400, lastFailure: "2026-03-04T05:00:00Z" }, kiro: { state: "HALF_OPEN" } }, rateLimitStatus: { "openai:k1": { queued: 2, running: 1, maxConcurrent: 4 }, idle: { queued: 0, running: 0 }, "groq:k": { queued: 0, running: 7, maxConcurrent: 8 } }, lockouts: { "m1": {} } }, { totalRequests: 123456, p95: 812.6 }],
  [{ status: "ok", providerHealth: {}, rateLimitStatus: {}, lockouts: {} }, "fail"],
  [{ providerHealth: { a: { state: "CLOSED" } } }, { totalRequests: "9", p95: null }],
  ["fail", { totalRequests: 1 }],
]) {
  const answers = { "/api/monitoring/health": health_, "/api/telemetry/summary": telemetry };
  const skill = load("src/lib/a2a/skills/healthReport.ts", { fetch: fetchFrom(answers), resolveOmniRouteBaseUrl });
  health.push([health_, telemetry, await run(() => skill.executeHealthReport(task("is everything healthy?")))]);
}

// ── quota management ─────────────────────────────────────────────────────────
const quotaProviders = {
  providers: [
    { provider: "openai", quotaTotal: 10000, quotaUsed: 2500, percentRemaining: 75, tokenStatus: "valid" },
    { provider: "groq", quotaTotal: 1000, quotaUsed: 950, percentRemaining: 5, tokenStatus: "valid" },
    { provider: "local", quotaTotal: null, quotaUsed: 12, percentRemaining: 100, tokenStatus: "unknown" },
    { provider: "gemini", quotaTotal: 1234567, quotaUsed: 0, percentRemaining: 100, tokenStatus: "expired" },
  ],
};
const quota = [];
for (const [content, quotaAnswer, combos] of [
  ["Which provider has the most quota? ranking", quotaProviders, { combos: [] }],
  ["suggest something FREE", quotaProviders, { combos: [{ id: "c1", name: "Free Tier Mix" }, { id: "c2", name: "paid" }, { id: "c3", name: "gratis-pack" }, { id: "c4" }] }],
  ["free please", quotaProviders, []],
  ["give me a summary", quotaProviders, "fail"],
  ["summary", "fail", "fail"],
  ["best?", { providers: [] }, { combos: [] }],
]) {
  const answers = { "/api/usage/quota": quotaAnswer, "/api/combos": combos };
  const skill = load("src/lib/a2a/skills/quotaManagement.ts", { fetch: fetchFrom(answers), resolveOmniRouteBaseUrl, normalizeQuotaResponse });
  quota.push([content, quotaAnswer, combos, await run(() => skill.executeQuotaManagement(task(content)))]);
}

// ── provider discovery ───────────────────────────────────────────────────────
const discoveryScope = (connections, breakers) => ({
  ...providers,
  REGISTRY,
  require: (specifier) => {
    if (specifier === "@/lib/db/providers") return { getProviderConnections: async () => connections };
    if (specifier === "@/shared/utils/circuitBreaker") return { getAllCircuitBreakerStatuses: () => breakers };
    throw new Error(`unexpected require ${specifier}`);
  },
});
const table = load("src/lib/a2a/skills/providerDiscovery.ts", discoveryScope([], []), "exports.providerCapabilities = providerCapabilities;");
const providerTable = Object.entries(providers.AI_PROVIDERS).map(([id, provider]) => ({
  id,
  name: provider.name || id,
  capabilities: table.providerCapabilities(id),
  modelCount: REGISTRY[id]?.models?.length || 0,
}));
const discovery = [];
const connections = [
  { provider: "openai", isActive: true },
  { provider: "groq", isActive: false },
  { provider: "ollama", isActive: null },
  { name: "no provider" },
];
const breakers = [
  { name: "openai", state: "CLOSED" },
  { name: "groq", state: "OPEN" },
  { name: "anthropic", state: "HALF_OPEN" },
];
for (const [content, metadata] of [
  ["which can do image generation?", undefined],
  ["find healthy providers for embeddings", undefined],
  ["local self-hosted please", undefined],
  ["plain chat", undefined],
  ["anything", { capability: "Video" }],
  ["web search", undefined],
  ["transcription", undefined],
  ["rerank", undefined],
  ["nothing matches", { capability: "teleport" }],
]) {
  const skill = load("src/lib/a2a/skills/providerDiscovery.ts", discoveryScope(connections, breakers));
  discovery.push([content, metadata ?? null, await run(() => skill.executeProviderDiscovery(task(content, metadata)))]);
}

// ── list capabilities ────────────────────────────────────────────────────────
const catalog = catalogModule.getCatalog().map((skill) => ({
  id: skill.id,
  name: skill.name,
  category: skill.category,
  area: skill.area,
  rawUrl: skill.rawUrl,
}));
const coverage = {
  api: { have: 2, total: 23 },
  cli: { have: 1, total: 21 },
  config: { have: 0, total: 1 },
  totalSkills: 3,
  generatedAt: "2026-03-04T05:06:07.890Z",
};
const capabilitiesSkill = load("src/lib/a2a/skills/listCapabilities.ts", {
  getCatalog: () => catalogModule.getCatalog(),
  computeCoverage: () => coverage,
});
const capabilities = await run(() => capabilitiesSkill.executeListCapabilities(task("what can you do?")));

// The runtime data of the native port, next to the oracle.
writeFileSync(
  out.replace(/a2a_skills_oracle\.json$/, "a2a_skills_data.json"),
  `${JSON.stringify({
    providers: providerTable.map((p) => [p.id, p.name, p.capabilities, p.modelCount]),
    catalog: catalog.map((c) => [c.id, c.name, c.category, c.area, c.rawUrl]),
  })}\n`
);
writeFileSync(
  out,
  `${JSON.stringify({ cost, health, quota, connections, breakers, discovery, coverage, capabilities }, null, 1)}\n`
);
console.log("ok", providerTable.length, catalog.length);
