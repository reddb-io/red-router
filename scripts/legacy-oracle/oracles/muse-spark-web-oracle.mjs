// Legacy Muse Spark (Meta AI web) executor pieces
// (open-sse/executors/muse-spark-web.ts): history folding, the cookie header,
// the WebSocket intro and prompt frames (the protobuf template mutation,
// including the legacy 32-bit varint decoding of untouched template fields),
// the WebSocket URL, the response event scanner and the continuation cache
// key. The executor is copied with its imports replaced by stubs (only pure
// functions are exercised) and an export list appended, and run with Node's
// type stripping. argv[2] is the legacy open-sse directory, argv[3] the output.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.argv[2];
const read = (path) => readFileSync(join(root, path), "utf8");
const dir = join(tmpdir(), "red-router-oracle", "muse-spark-web");
const copy = (path, text) => {
  mkdirSync(dirname(join(dir, path)), { recursive: true });
  writeFileSync(join(dir, path), text);
  return pathToFileURL(join(dir, path)).href;
};
const cookieUrl = copy("webCookieAuth.ts", read("../src/lib/providers/webCookieAuth.ts"));
const source = read("executors/muse-spark-web.ts");
const body = source.slice(source.indexOf("const META_AI_GRAPHQL_API"));
const stubs = `import { createHash, randomUUID } from "node:crypto";
import { Buffer } from "node:buffer";
import { normalizeSessionCookieHeader, normalizeSessionCookieHeaders } from ${JSON.stringify(cookieUrl)};
const WebSocket = class {};
class BaseExecutor { constructor() {} }
const mergeUpstreamExtraHeaders = () => {};
const getRotatingApiKey = (_id, first) => first;
const prepareToolMessages = () => { throw new Error("unused"); };
const buildToolAwareResult = () => { throw new Error("unused"); };
const sanitizeErrorMessage = (message) => message;
function isRecord(value) { return !!value && typeof value === "object" && !Array.isArray(value); }
`;
const exports = `
export { parseOpenAIMessages, buildWsIntroFrame, buildWsPromptFrame, buildWsUrl, parseWsResponseEvents, makeConversationCacheKey, encodeBase62, buildMetaAiHeaders, estimateTokens, META_WS_HOME_TEMPLATE_B64, META_WS_CHAT_TEMPLATE_B64 };
`;
const legacy = await import(copy("muse-spark-web.ts", stubs + body + exports));

const histories = [
  [{ role: "user", content: "Hello" }],
  [
    { role: "system", content: "Be brief." },
    { role: "user", content: "Hi" },
    { role: "assistant", content: "Hello!" },
    { role: "user", content: "  What is 2+2?  " },
  ],
  [
    { role: "developer", content: "Rules" },
    { role: "user", content: [{ type: "text", text: "part one" }, { type: "image_url", image_url: { url: "x" } }, { type: "input_text", text: "part two" }] },
    { role: "assistant", content: [{ type: "text", text: "  " }] },
    { role: "tool", content: "tool output" },
  ],
  [{ role: "assistant", content: "prefill only" }],
  [{ role: "user", content: "" }, { role: "user", content: null }],
  [{ content: "no role" }, { role: "assistant", content: "a" }, { role: "user", content: "b" }, { role: "user", content: "c" }],
];
const parsed = histories.map((messages) => ({ messages, parsed: legacy.parseOpenAIMessages(messages) }));

const cookies = ["abc123", "  Bearer ecto_1_sess=xyz; other=1 ", "cookie: datr=1", '[{"name":"ecto_1_sess","value":"v1"},{"name":"x","value":"y","domain":".meta.ai"}]', "[]", "", "   "];
const cookieHeaders = cookies.map((input) => ({ input, header: legacy.normalizeMetaAiCookieHeader(input) }));

const b64 = (bytes) => Buffer.from(bytes).toString("base64");
const prompts = ["Hi", "Olá, mundo — ✓ 🚀", "x".repeat(200), "y".repeat(20000), ""];
const frames = [];
for (const [template, name] of [[legacy.META_WS_HOME_TEMPLATE_B64, "home"], [legacy.META_WS_CHAT_TEMPLATE_B64, "chat"]]) {
  for (const prompt of prompts) {
    for (const [submittedMs, uniqueMessageId] of [[1764600000123, 17646000001234567], [1, 10001]]) {
      const conversationId = "c.0Abc123XyZ0000000001";
      const options = { templateB64: template, requestId: "11111111-2222-4333-8444-555555555555", userMessageId: "66666666-7777-4888-9999-000000000000", submittedMs, uniqueMessageId };
      frames.push({ template: name, prompt: prompt.length > 300 ? { repeat: prompt[0], count: prompt.length } : prompt, conversationId, submittedMs, uniqueMessageId, frame: b64(legacy.buildWsPromptFrame(prompt, conversationId, options)) });
    }
  }
}
const intro = ["c.0Abc123XyZ0000000001", "c.zzzzzzzzzzzzzzzzzzz"].map((conversationId) => ({ conversationId, frame: b64(legacy.buildWsIntroFrame(conversationId)) }));
const urls = [["ecto1:abc+/=", "r-1"], ["ecto1:x y&z", "11111111-2222-4333-8444-555555555555"]].map(([authorization, requestId]) => ({ authorization, requestId, url: legacy.buildWsUrl(authorization, requestId) }));

const payloads = [
  '{"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":"Hel"}}}]}}',
  'junk{"type":"patch","operations":[{"op":"delta","path":"/sections/0/view_model/primitive/text","value":"lo \\"q\\" {x}"}]}tail{"type":"patch","operations":[]}',
  '{"a":{"b":"}"}} {broken {"type":"full"}',
  "no json here",
  '{"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":"Hello world"}}}]}}{"x":1',
];
const events = payloads.map((payload) => ({ payload, events: legacy.parseWsResponseEvents(payload) }));

const keys = [
  ["conn-1", "muse-spark", [{ role: "user", content: "Hi" }, { role: "assistant", content: "Hello!" }]],
  ["conn-2", "muse-spark-thinking", [{ role: "system", content: "S" }, { role: "user", content: "Olá" }, { role: "assistant", content: "✓" }]],
  ["c", "m", []],
].map(([connectionId, model, prefix]) => ({ connectionId, model, prefix, key: legacy.makeConversationCacheKey(connectionId, model, prefix) }));

const base62 = ["0", "1", "61", "62", "18446744073709551615", "340282366920938463463374607431768211455", "30556599012473483386722656256"].map((value) => ({ value, pad: 19, encoded: legacy.encodeBase62(BigInt(value), 19) }));
const tokens = ["", "a", "abcd", "abcde", "🚀🚀", "x".repeat(17)].map((text) => ({ text, tokens: legacy.estimateTokens(text) }));
const headers = legacy.buildMetaAiHeaders("ecto_1_sess=v");

writeFileSync(process.argv[3], JSON.stringify({ parsed, cookieHeaders, frames, intro, urls, events, keys, base62, tokens, headers }, null, 1) + "\n");
