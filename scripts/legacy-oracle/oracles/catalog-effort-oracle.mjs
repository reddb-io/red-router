// Regenerate with node scripts/legacy-oracle/run-oracle.mjs catalog-effort
// Reduce the TypeScript provider registry to its explicit effort declarations
// and registered parameter aliases. No upstream requests or database reads.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";
const [base, output] = process.argv.slice(2);
// The Next resolver accepts a directory here. Node's native TS loader
// needs its index module explicitly. Keep the hook local to this oracle.
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "@omniroute/open-sse/config/providers/registry/codex") {
      return next(`${base}/open-sse/config/providers/registry/codex/index.ts`, context);
    }
    return next(specifier, context);
  },
});
const { REGISTRY } = await import(`${base}/open-sse/config/providerRegistry.ts`);
const { hideRegisteredEffortAliases } = await import(`${base}/src/app/api/v1/models/catalogEffortAliases.ts`);
const { appendSyncedEffortVariants } = await import(`${base}/open-sse/utils/syncedEffortVariants.ts`);
const { appendClaudeEffortVariants } = await import(`${base}/open-sse/utils/claudeEffortVariants.ts`);

const registry = {};
const defaults = {};
const aliases = {};
for (const entry of Object.values(REGISTRY)) {
  if (entry.defaultSupportedThinkingEfforts?.length) defaults[entry.id] = entry.defaultSupportedThinkingEfforts;
  for (const model of entry.models) {
    if (model.supportedThinkingEfforts?.length) {
      (registry[entry.id] ??= {})[model.id] ??= model.supportedThinkingEfforts;
    }
  }
  if (!["codex", "glm", "glm-cn", "glmt"].includes(entry.id)) continue;
  const rows = entry.models.map(({ id }) => ({ id, owned_by: entry.id }));
  const kept = new Set(hideRegisteredEffortAliases(rows).map(({ id }) => id));
  for (const { id } of rows) {
    if (!kept.has(id)) (aliases[entry.id] ??= {})[id] = id.slice(0, id.lastIndexOf("-"));
  }
}
const cases = [
  { id: "acme/reasoner", root: "reasoner", owned_by: "acme", capabilities: { effort_tiers: ["low", "high"] } },
  { id: "acme/reasoner-high", owned_by: "acme", capabilities: { effort_tiers: ["low"] } },
  { id: "acme/reasoner-max", owned_by: "acme", capabilities: { effort_tiers: ["low"] } },
  { id: "combo", owned_by: "combo", capabilities: { effort_tiers: ["high"] } },
  ...["glm", "glmt", "codex", "kimi-coding", "devin-cli"].map((owned_by) => ({
    id: owned_by + "/m", owned_by, capabilities: { effort_tiers: ["low"] },
  })),
  { id: "claude/claude-fable-5-1", owned_by: "claude", name: "Fable" },
  { id: "claude/claude-opus-4-6", owned_by: "claude" },
  { id: "kiro/claude-opus-5", owned_by: "kiro" },
];
const expected = appendSyncedEffortVariants(appendClaudeEffortVariants(cases)).slice(cases.length);
writeFileSync(output, JSON.stringify({registry, defaults, aliases, cases, expected}) + "\n");
console.log(`catalog-effort: ${Object.keys(registry).length} providers, ${expected.length} variants`);
