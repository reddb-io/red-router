// Run deterministic TypeScript leaves in isolation. Stub only the config
// lookup. All filtering, error matching and merging use the original code.
import { readFileSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { join } from "node:path";
import { runInNewContext } from "node:vm";

const [, , root, output] = process.argv;
function legacy(path, name, globals = {}) {
  const source = readFileSync(join(root, path), "utf8")
    .replace(/^import .*$/gm, "").replace(/^export /gm, "");
  return runInNewContext(stripTypeScriptTypes(source) + "\n" + name, globals);
}
const detect = legacy("open-sse/config/providerFieldStrips.ts", "detectUnsupportedParam");
const cases = [
  "Unsupported parameter(s): thinking", "Unsupported parameter: max_tokens",
  "Unsupported parameter 'reasoning_budget'", "Unsupported parameters: top_p",
  "\x60temperature\x60 is deprecated for this model.", "temperature is deprecated",
  "Unsupported parameter: input", "Unsupported parameter: model", "Unsupported parameter: messages",
  "Unsupported parameter: SYSTEM", "Unsupported parameter: contents", "Unsupported parameter: stream",
  "Rate limit exceeded", "Missing required parameter: max_tokens",
].map(message => ({ message, name: detect(message) }));
let current;
const apply = legacy("open-sse/translator/paramSupport.ts", "applyConfigFilters", {
  getParamFilterConfig: () => current,
});
const filters = [];
for (const blocked of [false, true]) {
  for (const allowed of [false, true]) {
    for (const modelBlock of [false, true]) {
      for (const modelAllow of [false, true]) {
        current = {
          block: blocked ? ["top_p"] : [], allow: allowed ? ["top_p"] : [],
          models: { m: { block: modelBlock ? ["top_p"] : [], allow: modelAllow ? ["top_p", "absent"] : [] } },
        };
        const before = { top_p: 0.8, temperature: 0, messages: [] };
        const after = { ...before };
        apply("p", "m", after, before);
        filters.push({ current, before, after });
      }
    }
  }
}
const merge = legacy("src/lib/radar/applyFeed.ts", "applyFeed");
const baseline = ["one","two","three","four"].map(modelId => ({
  provider: "p", modelId, displayName: modelId, enabled: true, origin: "baseline",
}));
const feed = ["one","two","four","new"].map(modelId => ({
  provider: "p", modelId, displayName: "Feed " + modelId, enabled: modelId !== "one",
  budget: { kind: "rate_only" }, freeType: "free", tosRisk: "low", familyId: null,
}));
const localOverrides = new Map([
  ["p:one", { displayName: "Local one", enabled: true }],
  ["p:three", { displayName: "Local three", enabled: false }],
  ["p:new", { enabled: false }],
]);
const tombstones = new Set(["p:four"]);
const project = rows => rows.map(({provider,modelId,displayName,origin,enabled,disabledBy}) =>
  ({provider,modelId,displayName,origin,enabled,disabledBy}));
const radar = {
  signed: project(merge({ baseline, feed, localOverrides: new Map(), tombstones: new Set() })),
  state: { ...Object.fromEntries(localOverrides), "p:four": { tombstoned: true } },
  expected: project(merge({ baseline, feed, localOverrides, tombstones })),
};
writeFileSync(output, JSON.stringify({cases, filters, radar}, null, 2) + "\n");
