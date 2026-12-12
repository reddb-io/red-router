// Run directly with Node >=24, without starting the legacy server or loading its database.
// node scripts/legacy-oracle/oracles/mcp-radar-catalog.mjs
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { pathToFileURL } from "node:url";

const root = process.argv[2] ? new URL(process.argv[2] + "/") : new URL("../../../", import.meta.url);
const output = process.argv[3] ? pathToFileURL(process.argv[3]) : new URL("rust/red-routerd/src/mcp_radar_oracle.json", root);
const budgets = new URL("open-sse/config/freeModelCatalog.data.ts", root);
const { FREE_MODEL_BUDGETS } = await import(budgets);
const digest = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex");

// Evaluate only the pure legacy functions. The surrounding modules load a real database.
async function functions(path, from, until) {
  const source = readFileSync(new URL(path, root), "utf8");
  const start = source.indexOf(from);
  const end = source.indexOf(until, start);
  assert.ok(start >= 0 && end > start, path);
  const body = stripTypeScriptTypes(source.slice(start, end));
  return import("data:text/javascript;base64," + Buffer.from(body).toString("base64"));
}

const { baselineToMergedEntries } = await functions(
  "src/lib/radar/index.ts", "export function baselineToMergedEntries", "export function getRadarCatalog("
);
const { getMcpRadarCatalog } = await functions(
  "open-sse/mcp-server/radarCatalog.ts", "type JsonRecord =", "async function handleRadarCatalog"
);
const project = (raw, args) => getMcpRadarCatalog(args, {
  async fetchJson(path) {
    assert.equal(path, "/api/radar/catalog");
    return raw;
  },
});

const baseline = { entries: baselineToMergedEntries(FREE_MODEL_BUDGETS), meta: null };
const projected = await project(baseline, {});
const cases = [];
for (const args of [{}, { enabledOnly: false }, { provider: " GrOQ ", familyId: " LLAMA-family " }, { familyId: "unknown" }]) {
  const raw = {
    meta: { version: "2026.08.08.1", tier: "community", fetchedAt: "2026-08-08T20:00:00Z", generatedAt: "omitted" },
    entries: [
      { provider: " groq ", modelId: "llama", displayName: "Llama on Groq", familyId: "llama-family",
        monthlyTokens: 200, creditTokens: 0, freeType: "recurring-daily", enabled: true, origin: "radar",
        capabilities: { tools: true, vision: false, thinking: false }, limits: { rpm: 30 },
        setup: { keyUrl: "https://secret.example/key", steps: ["do not expose"] } },
      { provider: "cerebras", modelId: "llama", familyId: "llama-family", monthlyTokens: 300,
        freeType: "recurring-daily", enabled: false, disabledBy: "radar", origin: "radar",
        capabilities: { tools: true, vision: false, thinking: true }, limits: { rpd: 100 } },
      { provider: "groq", modelId: "\uFEFFalpha ", freeType: false, familyId: false, origin: "local",
        monthlyTokens: -10, creditTokens: "10", capabilities: { tools: "yes" }, limits: { rpm: -1, tpm: 3.5 } },
      { provider: "Beta", modelId: "b", origin: "other", disabledBy: "local", capabilities: {}, limits: [] },
      { provider: "", modelId: "missing" }, { provider: "A", modelId: " " }, null,
    ],
  };
  cases.push({ args, raw, expected: await project(raw, args) });
}
const invalid = { entries: "invalid", meta: { version: 4, tier: "live" } };
cases.push({ args: {}, raw: invalid, expected: await project(invalid, {}) });

const oracle = {
  sourceHash: digest(readFileSync(budgets, "utf8").replaceAll("\r\n", "\n")),
  count: projected.models.length,
  idsHash: digest(projected.models.map(({ provider, modelId }) => [provider, modelId])),
  groq: await project(baseline, { provider: "GROQ" }),
  cases,
};
writeFileSync(new URL("mcp_radar_baseline.json", output),
  '{"entries":[\n' + baseline.entries.map((entry) => JSON.stringify(entry)).join(",\n") + '\n],"meta":null}\n');
writeFileSync(output, JSON.stringify(oracle, null, 2) + "\n");
console.log("Radar baseline", oracle.count, "models,", cases.length, "projection cases");
