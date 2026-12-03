// The registry view the legacy `supportsXHighEffort("claude", model)` reads
// (open-sse/config/providerModels.ts), reduced to the entries that decide it:
//
// - `claude`: the Claude provider catalog with each model's flag;
// - `global`: per model id, the flag of the entry `getGlobalModel` picks (the
//   richest entry across providers), for the ids that carry a flag and for the
//   unflagged ids that would otherwise resolve to a flagged one (an unflagged
//   exact match stops the lookup, so it has to stay visible).
//
// `thinking_signature` is the legacy `DEFAULT_THINKING_CLAUDE_SIGNATURE`, the
// placeholder of a replayed thinking block.
//
// `cases` pins `supportsXHighEffort("claude", id)` and
// `supportsClaudeMaxEffort(id)` for every id whose answer is not the default
// and a sample of the rest.
import { writeFileSync } from "node:fs";

const base = process.argv[2];
const out = process.argv[3];
const registry = await import(`${base}/open-sse/config/providerModels.ts`);
const { DEFAULT_THINKING_CLAUDE_SIGNATURE } = await import(`${base}/open-sse/config/defaultThinkingSignature.ts`);

// Legacy `modelRichness`.
function richness(model) {
  let score = 0;
  if (model.supportsXHighEffort !== undefined) score += 10;
  if (model.supportsReasoning !== undefined) score += 5;
  if (model.contextLength !== undefined) score += 3;
  if (model.maxOutputTokens !== undefined) score += 2;
  if (model.supportsVision !== undefined) score += 2;
  if (model.toolCalling !== undefined) score += 2;
  if (model.interleavedField !== undefined) score += 1;
  if (model.unsupportedParams !== undefined) score += 1;
  return score;
}

const winners = new Map();
for (const models of Object.values(registry.PROVIDER_MODELS)) {
  for (const model of models) {
    const current = winners.get(model.id);
    if (!current || richness(model) > richness(current)) winners.set(model.id, model);
  }
}
const flag = (model) => (model.supportsXHighEffort === undefined ? null : model.supportsXHighEffort !== false);
const flagged = new Map([...winners].filter(([, model]) => model.supportsXHighEffort !== undefined).map(([id, model]) => [id, flag(model)]));

// Whether `id` reaches a flagged entry through the exact, basename or prefix
// step of `getGlobalModel` when only flagged entries are visible.
function reachesFlagged(id) {
  if (flagged.has(id)) return true;
  const basename = id.split("/").pop() || id;
  if (flagged.has(basename)) return true;
  return [...flagged.keys()].some((candidate) => basename.startsWith(candidate));
}
const global = [...flagged];
for (const [id, model] of winners) {
  if (model.supportsXHighEffort === undefined && reachesFlagged(id)) global.push([id, null]);
}
global.sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0));

const claude = registry.getModelsByProviderId("claude").map((model) => [model.id, flag(model)]);

const ids = [...winners.keys()];
const synthetic = [
  "claude-opus-4-6-thinking", "claude-opus-4.6", "anthropic/claude-opus-4.6", "anthropic/claude-sonnet-4.5", "claude-sonnet-4-5", "claude-sonnet-4-5-high",
  "claude-opus-4-5", "claude-haiku-4-5", "claude-haiku-4-5-xhigh", "claude-opus-4-7-max", "us.anthropic.claude-opus-4-6-v1:0", "bedrock/claude-sonnet-4-6",
  "claude-3-5-sonnet-20241022", "claude-3-haiku-20240307", "claude-3-opus", "claude", "my-claude-proxy", "claudette-1", "notclaude-opus-4-6",
  "CLAUDE-OPUS-4-6", "Claude-Haiku-4-5-20251001", "glm-5", "glm-5.1", "glm-5.1-flash", "zai/glm-5.2", "kimi-k3", "kimi-k3-free", "moonshotai/kimi-k3-free",
  "kimi-k2", "gpt-5.5", "gpt-5.5-xhigh", "unknown-model", "", "trailing/", "a/b/claude-sonnet-4-6", "claude-sonnet-4-6-20260101", "claude-sonnet-4-20250514",
  "claude-opus-4-1-20250805", "claude-fable-5-1", "claude-fable-5-20260301", "vertex/claude-opus-4-5@20251101", "claude_opus_4_6", "x.claude.haiku", "haiku",
];
const cases = [];
const seen = new Set();
function add(id) {
  if (seen.has(id)) return;
  seen.add(id);
  cases.push([id, registry.supportsXHighEffort("claude", id) ? 1 : 0, registry.supportsClaudeMaxEffort(id) ? 1 : 0]);
}
for (const id of synthetic) add(id);
ids.forEach((id, index) => {
  const xhigh = registry.supportsXHighEffort("claude", id);
  const max = registry.supportsClaudeMaxEffort(id);
  if (!xhigh || max || index % 12 === 0) add(id);
});

writeFileSync(out, `${JSON.stringify({ claude, global, thinking_signature: DEFAULT_THINKING_CLAUDE_SIGNATURE, cases })}\n`);
console.log(`claude-effort-models: ${claude.length} claude, ${global.length} global, ${cases.length} cases`);
