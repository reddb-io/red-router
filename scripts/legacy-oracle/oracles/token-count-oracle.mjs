// Legacy /v1/messages/count_tokens and /v1/responses/input_tokens local
// counting: the route schemas (`v1CountTokensSchema`,
// `v1ResponsesInputTokensSchema`) through `validateBody` and
// `formatValidationMessage`, the count_tokens estimate
// (`buildEstimatedCountResponse` and its block helpers), the input_tokens
// count (`countInputItem`, `countTools` and the handler tail with its overhead
// and margin), and the provider count plausibility bound
// (`isInputTokenCountPlausible`). The tokenizer is replaced by the UTF-16
// length so the oracle pins what is counted, not the BPE (the Rust side uses
// the same tiktoken encodings).
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const schemas = await import(`${root}src/shared/validation/schemas/apiV1.ts`);
const ts = (await import("typescript")).default;
const read = (relative) => readFileSync(fileURLToPath(`${root}${relative}`), "utf8").replace(/\r\n/g, "\n");
const functionSource = (source, name) => {
  const start = source.search(new RegExp(`(export )?(async )?function ${name}[<(]`));
  if (start < 0) throw new Error(`missing ${name}`);
  const end = source.indexOf("\n}\n", start);
  return source.slice(start, end + 2).replace(/^export /, "");
};
const transpile = (code) => ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;

const helpers = read("src/shared/validation/helpers.ts");
const { validateBody, formatValidationMessage } = new Function(
  `${transpile(["validateBody", "formatValidationMessage"].map((name) => functionSource(helpers, name)).join("\n"))}\nreturn { validateBody, formatValidationMessage };`
)();

const counter = (text) => (!text || typeof text !== "string" ? 0 : text.length);

const countSource = read("src/app/api/v1/messages/count_tokens/route.ts");
const estimate = new Function(
  "countTextTokens",
  `const CORS_HEADERS = {};
class Response { constructor(body) { this.body = body; } }
${transpile(["safeStringify", "estimateContentBlockTokens", "estimateToolResultTokens", "buildEstimatedCountResponse"].map((name) => functionSource(countSource, name)).join("\n"))}
return (body) => JSON.parse(buildEstimatedCountResponse(body, {}).body).input_tokens;`
)(counter);

const inputSource = read("src/app/api/v1/responses/input_tokens/route.ts");
const constants = inputSource.match(/^const [A-Z_]+ = [\d.]+;$/gm).join("\n");
const tailStart = inputSource.indexOf("  let tokens = 0;", inputSource.indexOf("tokenizerContextFromBody(record)"));
const tailEnd = inputSource.indexOf("  return json({\n    object");
const inputCount = new Function(
  "countTextTokens",
  `${constants}
${transpile(["asRecord", "stringify", "countContentPart", "countInputItem", "countTools"].map((name) => functionSource(inputSource, name)).join("\n"))}
return (record) => { const ctx = {};
${transpile(inputSource.slice(tailStart, tailEnd))}
return inputTokens; };`
)(counter);

const usageSource = read("open-sse/utils/usageTracking.ts");
const plausibleStart = usageSource.indexOf("const INPUT_USAGE_BYTE_MULTIPLIER");
const plausible = new Function(
  `${transpile(usageSource.slice(plausibleStart, usageSource.indexOf("\n}\n", usageSource.indexOf("function getSerializedBodyBytes")) + 2))}
${transpile(functionSource(usageSource, "isInputTokenCountPlausible"))}
return isInputTokenCountPlausible;`
)();

const countBodies = [
  null,
  [],
  "text",
  {},
  { messages: [] },
  { messages: "hi" },
  { messages: [{}] },
  { messages: [{ content: "" }] },
  { messages: [{ content: "   " }] },
  { messages: [{ content: 5 }] },
  { messages: [{ content: [] }] },
  { messages: [{ content: [{ type: 3 }] }] },
  { messages: [{ content: [{ text: 4 }] }] },
  { messages: [{ content: ["x"] }] },
  { messages: [{ role: "user", content: "  Hello there \n" }] },
  { model: "claude-sonnet-4", messages: [{ role: "user", content: "Hello" }], system: "Be brief" },
  { messages: [{ content: "hi" }], system: [{ type: "text", text: "sys" }, { type: "image" }, { type: "text", text: 4 }] },
  { messages: [{ content: "hi" }], system: 7 },
  {
    messages: [
      { role: "user", content: [{ type: "text", text: "look" }, { type: "image", source: { data: "abc" } }] },
      { role: "assistant", content: [{ type: "tool_use", id: "t1", name: "read", input: { path: "a.txt" } }, { type: "thinking", thinking: "hmm" }, { type: "redacted_thinking", data: "x" }] },
      { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: "file body" }] },
      { role: "user", content: [{ type: "tool_result", content: [{ type: "text", text: "nested" }, { type: "image" }, { type: "text", text: 5 }] }] },
      { role: "user", content: [{ type: "tool_result", content: { type: "text" } }, { type: "tool_use", input: "raw" }, { type: "tool_use" }, { type: "text" }] },
    ],
  },
  { messages: [{ content: "hi" }, { content: [{ type: "text", text: "  spaced  " }] }], model: 9 },
];

const inputBodies = [
  null,
  [],
  "x",
  {},
  { model: 5 },
  { instructions: 5 },
  { input: 5 },
  { input: {} },
  { tools: {} },
  { model: "gpt-5", input: "Hello there" },
  { model: "gpt-5", instructions: "Be brief", input: "Hi" },
  { input: [] },
  { input: ["plain", 4, null] },
  {
    model: "codex/gpt-5",
    input: [
      { role: "user", content: "hi" },
      { role: "user", content: [{ type: "input_text", text: "a" }, { type: "input_image", image_url: "x" }, "s", { type: "refusal", refusal: "no" }, { type: "custom", data: 1 }, { type: "text", text: 5 }] },
      { type: "function_call", name: "f", arguments: "{\"a\":1}", call_id: "c1" },
      { type: "function_call_output", call_id: "c1", output: "done" },
      { type: "reasoning", summary: [{ type: "summary_text", text: "r" }] },
      { type: "message", text: null, output: { x: 1 } },
    ],
  },
  { input: "x", tools: [] },
  { input: "x", tools: [{ type: "function", name: "f" }, "s"] },
  { input: "x", tool_choice: "auto", text: { format: { type: "text" } }, reasoning: { effort: "low" } },
  { input: "x", tool_choice: { type: "function", name: "f" } },
  { tools: [{ name: "t" }] },
  { reasoning: null },
];

const plausibilityCases = [
  [10, { messages: [{ content: "hi" }] }],
  [8200, { messages: [{ content: "hi" }] }],
  [100000, { messages: [{ content: "hi" }] }],
  [-1, { messages: [{ content: "hi" }] }],
  [100000, { messages: [{ content: "hi", file_id: "f1" }] }],
  [100000, { messages: [{ content: [{ type: "image", image_url: "  " }] }] }],
  [100000, { messages: [{ content: [{ type: "image", image_url: false }] }] }],
];

const result = {
  count_tokens: countBodies.map((body) => {
    const validation = validateBody(schemas.v1CountTokensSchema, body);
    return validation.success
      ? { body, data: validation.data, estimate: estimate(validation.data) }
      : { body, error: validation.error };
  }),
  input_tokens: inputBodies.map((body) => {
    const validation = validateBody(schemas.v1ResponsesInputTokensSchema, body);
    return validation.success
      ? { body, count: inputCount(validation.data) }
      : { body, message: formatValidationMessage(validation.error) };
  }),
  plausible: plausibilityCases.map(([tokens, body]) => ({ tokens, body, plausible: plausible(tokens, body) })),
};
writeFileSync(out, `${JSON.stringify(result, null, 1)}\n`);
console.log(`token-count: ${countBodies.length + inputBodies.length + plausibilityCases.length} cases`);
