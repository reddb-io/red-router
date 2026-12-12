// node scripts/legacy-oracle/run-oracle.mjs learned-capabilities
// These three TS leaves have no imports. Keep each singleton map in a separate
// context, and the probe tests independent of the machine's environment.
import { readFileSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { join } from "node:path";
import { runInNewContext } from "node:vm";

const [, , root, output] = process.argv;
function original(path, names) {
  const code = readFileSync(join(root, "open-sse", path), "utf8");
  return runInNewContext(
    stripTypeScriptTypes(code.replace(/^export /gm, "")) + "\n({" + names.join(",") + "})",
    { process: { env: {} } },
  );
}
const effort = original("services/learnedReasoningEffortCaps.ts", [
  "parseReasoningEffortEnum",
  "clampToLearned",
  "recordLearnedReasoningEffort",
  "nextProbeReasoningEffort",
  "REASONING_EFFORT_ORDER",
]);
const budgets = original("services/learnedThinkingCaps.ts", [
  "parseThinkingBudgetMax",
  "recordLearnedThinkingCap",
]);
const nested = original("utils/thinkingBudget.ts", [
  "readNestedThinkingBudget",
  "clampNestedThinkingBudget",
]);

const tiers = effort.REASONING_EFFORT_ORDER;
const enums = [
  "reasoning_effort: unknown variant \x60xhigh\x60, expected one of \x60none\x60, \x60high\x60, \x60medium\x60, \x60low\x60, \x60minimal\x60",
  "Unexpected reasoning effort high. Supported types are xhigh (default), medium, and low.",
  "This model always engages in thinking and cannot be disabled; please use low, high, or max",
  "please use high, or max",
  'Invalid option: expected one of "low"|"medium"|"high"|"xhigh"|"max"',
  "expected one of \x60none\x60, \x60turbo\x60, \x60high\x60",
  "expected one of foo, bar",
  "Invalid request parameters",
].map((message) => {
  const accepted = effort.parseReasoningEffortEnum(message);
  return {
    message,
    accepted,
    clamps: accepted ? tiers.map((t) => effort.clampToLearned(t, new Set(accepted))) : [],
  };
});
const successive = [
  ["low", "medium", "high"],
  ["low", "medium", "high", "max"],
  ["none", "high"],
  ["medium", "high"],
].map((values) => ({
  values,
  learned: [...effort.recordLearnedReasoningEffort("custom", "model", values)],
}));
const probes = tiers.map((tier) => effort.nextProbeReasoningEffort(tier));
const steps = [131072, 32768, 24576, 131072, 8192].map((failed) => ({
  failed,
  cap: budgets.recordLearnedThinkingCap("custom", "model", failed),
}));
const ranges = [
  "thinking_budget must be in the range [-1, 65535]",
  "thinkingBudget must be in the range [-1, 24576]",
  "thinkingBudget range [0, 8192]",
  "max_tokens must be in the range [1, 512]",
].map((message) => ({ message, max: budgets.parseThinkingBudgetMax(message) }));
const bodies = [
  { generationConfig: { thinkingConfig: { thinkingBudget: 32768, includeThoughts: true } } },
  { request: { generationConfig: { thinkingConfig: { thinking_budget: 65535 } } } },
  { generationConfig: { thinkingConfig: { thinkingBudget: -1, thinking_budget: 8192 } } },
  { generationConfig: { thinkingConfig: { thinkingLevel: "HIGH" } } },
].map((body) => {
  const expected = structuredClone(body);
  const budget = nested.readNestedThinkingBudget(expected);
  const changed = nested.clampNestedThinkingBudget(expected, 24576);
  return { body, expected, budget, changed };
});
writeFileSync(output, JSON.stringify({ tiers, enums, successive, probes, steps, ranges, bodies }) + "\n");
