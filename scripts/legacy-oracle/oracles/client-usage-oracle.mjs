// Final, non-streaming presentation only. Pin the buffer rather than read
// operator settings from the machine which regenerates these cases.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";

const [, , base, output] = process.argv;
// usageTracking imports the logging path too. This oracle must never write
// provider usage, so reject any attempt to reach it.
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "@/lib/usageDb") {
      const stub = "export function appendRequestLog() { throw Error('unexpected request log'); }";
      return { url: "data:text/javascript," + encodeURIComponent(stub), shortCircuit: true, format: "module" };
    }
    return next(specifier, context);
  },
});
const { applyClientUsageBuffer } = await import(base + "/open-sse/handlers/chatCore/clientUsageBuffer.ts");
const { setBufferTokensCache } = await import(base + "/open-sse/utils/usageTracking.ts");

const cases = [];
const body = { model: "target", messages: [{ role: "user", content: "HelloWorld! 雨💡" }] };
const content = "Hello\n\"world\" 💡";
const reported = { prompt_tokens: 69, completion_tokens: 3, total_tokens: 72 };
const responses = { input_tokens: 69, output_tokens: 3, total_tokens: 72 };

function sample(name, usage, opts = {}) {
  const { format = "openai", buffer = 2000, bridge = false, request = body } = opts;
  const answer = format === "openai"
    ? { choices: [{ message: { content: opts.content ?? content } }], usage }
    : { output: [], usage };
  const expected = structuredClone(answer);
  setBufferTokensCache(buffer);
  applyClientUsageBuffer(expected, request, format, {
    preserveContextBudgetInVisibleUsage: bridge,
  });
  cases.push({ name, format, buffer, bridge, request, answer, expected });
}

for (const bridge of [false, true]) {
  const opts = { bridge };
  const route = bridge ? "bridge" : "ordinary";
  sample(route + "-real", reported, opts);
  sample(route + "-missing-total", { prompt_tokens: 7, completion_tokens: 2 }, opts);
  sample(route + "-estimated", { ...reported, estimated: true }, opts);
  sample(route + "-no-usage", undefined, opts);
  sample(route + "-zero-stub", { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 }, opts);
  sample(route + "-disabled", reported, { ...opts, buffer: 0 });
  sample(route + "-custom", reported, { ...opts, buffer: 37 });
  sample(route + "-cache", { ...reported, cache_read_input_tokens: 11, tokens_per_second: 8 }, opts);
  sample(route + "-renamed", responses, opts);
  sample(route + "-responses", responses, { ...opts, format: "openai-responses" });
  sample(route + "-responses-missing", undefined, { ...opts, format: "openai-responses" });
  sample(route + "-responses-mapped", reported, { ...opts, format: "openai-responses" });
  sample(route + "-responses-estimate", { ...responses, estimated: true }, { ...opts, format: "openai-responses" });
}
sample("tools-and-astral", undefined, { request: { ...body, tools: [{ name: "lookup", description: "💡" }] }, content: "🌎" });
sample("empty-answer", undefined, { content: "" });
sample("implausible", { ...reported, prompt_tokens: 999999, cached_tokens: 48000,
  prompt_tokens_details: { cached_tokens: 48000, cache_creation_tokens: 17, other: 2 } });
sample("responses-implausible", { ...responses, input_tokens: 999999, input_tokens_details: { cached_tokens: 48000, cache_write_tokens: 17 } }, { format: "openai-responses" });
sample("remote-context", { ...responses, input_tokens: 999999, total_tokens: 1000002 }, { format: "openai-responses", request: { previous_response_id: "resp_1" } });
sample("file-reference", { ...reported, prompt_tokens: 999999, total_tokens: 1000002 }, { request: { messages: [{ content: [{ file_id: "file_a" }] }] } });
sample("no-private-fields", { ...reported, provider_secret: "ignored", context_budget_total_tokens: 6000 });
sample("responses-tools", { ...responses, cost_in_usd_ticks: 23, server_side_tool_usage: { search: 1 }, output_tokens_details: { reasoning_tokens: 2 } }, { format: "openai-responses" });

writeFileSync(output, JSON.stringify(cases) + "\n");
console.log("client-usage: " + cases.length + " final responses");
