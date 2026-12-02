// Legacy /v1/completions shaping: the prompt-to-messages normalization of the
// route (taken from its source text) and the text-completion projection of a
// chat answer (`toTextCompletionObject`, `transformSseData`).
import { readFileSync, writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const { fileURLToPath } = await import("node:url");
const transform = await import(`${root}src/app/api/v1/completions/textCompletionTransform.ts`);
const route = readFileSync(fileURLToPath(`${root}src/app/api/v1/completions/route.ts`), "utf8").replace(/\r\n/g, "\n");
// The route's normalization condition and body, checked against its source.
for (const needle of [
  "if (body.prompt !== undefined && !body.messages) {",
  'const prompt = Array.isArray(body.prompt) ? body.prompt.join("\\n") : String(body.prompt);',
  'messages: [{ role: "user", content: prompt }],',
  "delete normalized.prompt;",
  'typeof body.model === "string" ? body.model : undefined',
]) {
  if (!route.includes(needle)) throw new Error(`route changed: ${needle}`);
}
const normalize = (body) => {
  if (!body || body.prompt === undefined || body.messages) return null;
  const prompt = Array.isArray(body.prompt) ? body.prompt.join("\n") : String(body.prompt);
  const normalized = { ...body, messages: [{ role: "user", content: prompt }] };
  delete normalized.prompt;
  return normalized;
};

const bodies = [
  { model: "m", prompt: "Say hi" },
  { model: "m", prompt: ["a", null, 3, "b"] },
  { model: "m", prompt: null },
  { model: "m", prompt: 42, max_tokens: 5 },
  { model: "m", prompt: { x: 1 } },
  { model: "m", prompt: "p", messages: [{ role: "user", content: "kept" }] },
  { model: "m", prompt: "p", messages: null },
  { model: "m", prompt: "p", messages: "" },
  { model: "m", messages: [{ role: "user", content: "chat" }] },
  { model: 5, prompt: "p" },
];
const normalized = bodies.map((body) => ({ body, normalized: normalize(body) }));

const objects = [
  {
    id: "chatcmpl-1", object: "chat.completion", created: 7, model: "up-model",
    choices: [{ index: 0, message: { role: "assistant", content: "hello" }, finish_reason: "stop", logprobs: null }],
    usage: { prompt_tokens: 1, completion_tokens: 2, total_tokens: 3 }, system_fingerprint: "fp",
  },
  { id: "c2", object: "chat.completion.chunk", created: 8, model: "up", choices: [{ index: 3, delta: { content: "par" } }] },
  { id: "c3", choices: [{ delta: { role: "assistant" } }, { text: "t", finish_reason: "length" }, "bad", null, { message: { content: 5 } }] },
  { id: "c4", choices: [{ message: { content: null }, delta: { content: "d" } }], usage: null, system_fingerprint: null },
  { choices: [] },
  { id: "x", choices: "nope" },
  [1, 2],
  "text",
  7,
  null,
];
const projected = [];
for (const value of objects) {
  for (const requested of [undefined, "asked/model"]) {
    projected.push({ value, requested: requested ?? null, out: transform.toTextCompletionObject(value, requested) ?? null });
  }
}
const sse = ["", "  ", "[DONE]", " [DONE] ", "not json", JSON.stringify(objects[1]), " " + JSON.stringify(objects[0]) + " ", "5", "null"].map((payload) => ({
  payload,
  out: transform.transformSseData(payload, "asked/model"),
}));

writeFileSync(out, JSON.stringify({ normalized, projected, sse }, null, 1) + "\n");
