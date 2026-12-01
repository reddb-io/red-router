// Legacy Kiro (AWS CodeWhisperer) executor pieces: the AWS EventStream framing
// (open-sse/executors/kiro/eventstream.ts), the event-stream-to-OpenAI-SSE
// transform (KiroExecutor.transformEventStreamToSSE with flushBufferedToolArgs,
// buildKiroFinishChunk and ensureKiroUsage from open-sse/executors/kiro.ts,
// kiroThinking.ts and kiroToolCallValidation.ts), the runtime region
// (open-sse/services/kiroRegion.ts), the External IdP helpers
// (open-sse/services/kiroExternalIdp.ts), buildKiroPayload
// (open-sse/translator/request/openai-to-kiro.ts) and the chatCore tool
// sanitizer (open-sse/utils/kiroSanitizer.ts).
//
// The functions are cut out of their sources by name and run with Node's type
// stripping; the registry lookup of a model's context window is replaced by
// the registry's own table, the model capability caps by the static model
// specs of the Kiro adaptive-thinking models and Date.now is pinned. argv[2] is the legacy
// open-sse directory, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = process.argv[2];
const here = dirname(fileURLToPath(import.meta.url));
const read = (path) => readFileSync(join(root, path), "utf8");

/** The text of a top-level function: its declaration to the first closing
 * brace at the start of a line (the formatter's top-level end). */
function cut(source, name) {
  const start = source.search(new RegExp(`(export )?function ${name}\\(`));
  if (start < 0) throw new Error(`function ${name} not found`);
  const end = source.indexOf("\n}", start);
  if (end < 0) throw new Error(`function ${name} has no end`);
  return source.slice(start, end + 2).replace(/^export /, "");
}

const NOW = Date.UTC(2026, 0, 1, 0, 0, 0);
Date.now = () => NOW;
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    super(...(args.length ? args : [NOW]));
  }
  static now() {
    return NOW;
  }
};
console.warn = () => {};

const dir = join(tmpdir(), "red-router-oracle", "kiro");
mkdirSync(dir, { recursive: true });
const write = (name, text) => {
  writeFileSync(join(dir, name), text);
  return pathToFileURL(join(dir, name)).href;
};

// ── The executor slice ──
const eventstreamUrl = write("eventstream.ts", read("executors/kiro/eventstream.ts"));
const thinkingUrl = write("kiroThinking.ts", read("executors/kiroThinking.ts"));
const validationUrl = write(
  "kiroToolCallValidation.ts",
  read("executors/kiroToolCallValidation.ts").replace('"./kiro/eventstream.ts"', '"./eventstream.ts"')
);
const kiro = read("executors/kiro.ts");
const methodStart = kiro.indexOf("  transformEventStreamToSSE(");
const methodEnd = kiro.indexOf("  async refreshCredentials(");
if (methodStart < 0 || methodEnd < 0) throw new Error("transformEventStreamToSSE not found");
const contextWindows = `
const KIRO_CONTEXT = { "claude-sonnet-5": 1000000, "claude-sonnet-4.5": 200000, "claude-haiku-4.5": 200000, "gpt-5.6-sol": 272000, "gpt-5.6-terra": 272000, "gpt-5.6-luna": 272000 };
function resolveKiroMaxInputTokens(model: string): number { return KIRO_CONTEXT[model] || 200000; }
`;
const executorUrl = write(
  "kiroExecutor.ts",
  [
    `import { splitInlineThinking, flushPendingThinking } from "./kiroThinking.ts";`,
    `import { ByteQueue, TEXT_ENCODER, parseEventFrame } from "./eventstream.ts";`,
    `import { KIRO_TOOL_CALL_WRAPPER, appendBufferedKiroToolInput, encodeSse, getBufferedKiroToolInput, validateKiroToolCallWrapperInput, validateKiroToolName } from "./kiroToolCallValidation.ts";`,
    "type JsonRecord = Record<string, unknown>;",
    "type KiroStreamState = any;",
    "type TransformStreamDefaultController = any;",
    cut(kiro, "flushBufferedToolArgs"),
    cut(kiro, "buildKiroFinishChunk"),
    contextWindows,
    cut(kiro, "ensureKiroUsage"),
    "export class KiroStream {",
    kiro.slice(methodStart, methodEnd),
    "}",
  ].join("\n")
);
const eventstream = await import(eventstreamUrl);
const { KiroStream } = await import(executorUrl);
void thinkingUrl;
void validationUrl;

// ── Region and External IdP ──
const region = await import(write("kiroRegion.ts", read("services/kiroRegion.ts")));
const idp = await import(write("kiroExternalIdp.ts", read("services/kiroExternalIdp.ts")));

// ── The request translator ──
const uuidUrl = pathToFileURL(join(here, "..", "legacy-deps", "node_modules", "uuid", "dist-node", "index.js")).href;
const helpersUrl = write("messageHelpers.ts", read("translator/request/openai-to-kiro/messageHelpers.ts"));
const adaptiveUrl = write("adaptiveThinking.ts", read("translator/request/openai-to-kiro/adaptiveThinking.ts"));
let translator = read("translator/request/openai-to-kiro.ts");
// capMaxOutputTokens / capThinkingBudget of src/lib/modelCapabilities.ts for a
// bare model id: the static spec's maxOutputTokens and thinkingBudgetCap
// (src/shared/constants/modelSpecs.ts); only the adaptive models reach them.
const KIRO_CAPS = `
const KIRO_MODEL_CAPS = { "claude-opus-5": [128000, 120000], "claude-sonnet-5": [128000, 120000] };
const capMaxOutputTokens = (model, requested) => {
  const cap = KIRO_MODEL_CAPS[model]?.[0] ?? null;
  const hasRequested = typeof requested === "number" && Number.isFinite(requested);
  if (cap === null) return hasRequested ? requested : null;
  return hasRequested ? Math.min(requested, cap) : cap;
};
const capThinkingBudget = (model, budget) => Math.min(budget, KIRO_MODEL_CAPS[model]?.[1] ?? budget);
`;
const replacements = [
  ['import { register } from "../registry.ts";', "const register = () => {};"],
  ['import { FORMATS } from "../formats.ts";', "const FORMATS = { OPENAI: 'openai', KIRO: 'kiro' };"],
  ['from "uuid";', `from "${uuidUrl}";`],
  ['import { capMaxOutputTokens, capThinkingBudget } from "@/lib/modelCapabilities";', KIRO_CAPS],
  ['from "./openai-to-kiro/messageHelpers.ts";', `from "${helpersUrl}";`],
  ['from "./openai-to-kiro/adaptiveThinking.ts";', `from "${adaptiveUrl}";`],
];
for (const [from, to] of replacements) {
  if (!translator.includes(from)) throw new Error(`translator import changed: ${from}`);
  translator = translator.replace(from, () => to);
}
const { buildKiroPayload } = await import(write("openaiToKiro.ts", translator));
const { sanitizeKiroTools } = await import(write("kiroSanitizer.ts", read("utils/kiroSanitizer.ts")));

// ── Frame encoding ──
const encoder = new TextEncoder();
const u32 = (value) => [(value >>> 24) & 255, (value >>> 16) & 255, (value >>> 8) & 255, value & 255];
function frame(headers, payload, { corruptPrelude = false, corruptMessage = false, headerType = 7 } = {}) {
  const headerBytes = [];
  for (const [name, value] of headers) {
    const n = encoder.encode(name);
    const v = encoder.encode(value);
    headerBytes.push(n.length, ...n, headerType, (v.length >> 8) & 255, v.length & 255, ...v);
  }
  const body = typeof payload === "string" ? [...encoder.encode(payload)] : payload;
  const total = 12 + headerBytes.length + body.length + 4;
  const prelude = [...u32(total), ...u32(headerBytes.length)];
  let preludeCrc = eventstream.crc32(Uint8Array.from(prelude));
  if (corruptPrelude) preludeCrc ^= 1;
  const withoutCrc = [...prelude, ...u32(preludeCrc), ...headerBytes, ...body];
  let messageCrc = eventstream.crc32(Uint8Array.from(withoutCrc));
  if (corruptMessage) messageCrc ^= 1;
  return Uint8Array.from([...withoutCrc, ...u32(messageCrc)]);
}
const event = (type, payload, options) =>
  frame(
    [
      [":event-type", type],
      [":content-type", "application/json"],
      [":message-type", "event"],
    ],
    payload === undefined ? "" : typeof payload === "string" ? payload : JSON.stringify(payload),
    options
  );
const hex = (bytes) => Buffer.from(bytes).toString("hex");

// ── Frames ──
const frames = [
  event("assistantResponseEvent", { content: "hi" }),
  event("assistantResponseEvent", { content: "é ✓ 😀" }),
  event("assistantResponseEvent", ""),
  event("assistantResponseEvent", "   \n "),
  event("assistantResponseEvent", "{not json"),
  event("toolUseEvent", [{ name: "a", toolUseId: "t1" }]),
  event("messageStopEvent", "null"),
  event("x", { content: "bad prelude" }, { corruptPrelude: true }),
  event("x", { content: "bad message crc is ignored" }, { corruptMessage: true }),
  frame([[":event-type", "x"], ["bin", "v"]], '{"a":1}', { headerType: 6 }),
  frame([], '{"a":[1,2,{"b":null}]}'),
  frame([["a", ""], ["", "empty name"]], "7"),
].map((bytes) => [hex(bytes), eventstream.parseEventFrame(bytes)]);
const crc = ["", "a", "123456789", "The quick brown fox jumps over the lazy dog"].map((text) => [text, eventstream.crc32(encoder.encode(text))]);

// ── ByteQueue ──
const queue = new eventstream.ByteQueue();
const queueOps = [];
for (const chunk of [[1, 2, 3], [], [4], [5, 6, 7, 8, 9]]) {
  queue.push(Uint8Array.from(chunk));
  queueOps.push(["push", chunk, queue.length]);
}
for (const op of [["peek", 0], ["peek", 2], ["peek", 6], ["read", 2], ["peek", 0], ["read", 4], ["read", 10], ["read", -1], ["peek", 0], ["read", 3], ["peek", 0], ["read", 0]]) {
  const value = op[0] === "peek" ? queue.peekUint32BE(op[1]) : queue.read(op[1]);
  queueOps.push([op[0], op[1], value === null ? null : op[0] === "read" ? [...value] : value, queue.length]);
}

// ── Streams ──
const text = (type, content) => event(type, { content });
const scenarios = {
  plain: [text("assistantResponseEvent", "Hello"), text("assistantResponseEvent", " world"), event("contextUsageEvent", { contextUsagePercentage: 12.5 }), event("meteringEvent", { unit: "credit", usage: 0.02 })],
  empty: [],
  emptyContent: [text("assistantResponseEvent", ""), event("contextUsageEvent", { contextUsagePercentage: 0 })],
  metadataUsage: [text("assistantResponseEvent", "ok"), event("metadataEvent", { usage: { inputTokens: 100, outputTokens: 7, cacheReadInputTokens: 40, cacheWriteInputTokens: 0 } })],
  metricsNested: [text("assistantResponseEvent", "ok"), event("metricsEvent", { metricsEvent: { prompt_tokens: 10, completion_tokens: 2, cache_creation_input_tokens: 5 } })],
  metadataNested: [event("metadataEvent", { metadataEvent: { usage: { inputTokens: 3, outputTokens: 4 } } })],
  cacheOnly: [event("metadataEvent", { usage: { cacheReadTokens: 9 } }), text("assistantResponseEvent", "abcdefghij"), event("contextUsageEvent", { contextUsagePercentage: 1 })],
  cacheOnlyNoPercent: [event("metadataEvent", { usage: { cacheCreationTokens: 2 } })],
  outputOnly: [text("assistantResponseEvent", "abc")],
  reasoning: [event("reasoningContentEvent", { text: "think" }), event("x", { reasoningText: { text: "more" } }), event("reasoningContentEvent", { reasoningText: "flat" }), event("reasoningContentEvent", { reasoningText: { Text: "Upper" } }), event("reasoningContentEvent", { signature: "sig" }), text("assistantResponseEvent", "answer")],
  reasoningFirst: [event("reasoningContentEvent", { text: "first" })],
  code: [event("codeEvent", { content: "let x = 1;" }), event("codeEvent", { content: "" })],
  stringTool: [event("toolUseEvent", { name: "Bash", toolUseId: "tool-1", input: '{"command":' }), event("toolUseEvent", { name: "Bash", toolUseId: "tool-1", input: '"ls"}' }), event("toolUseEvent", { name: "Bash", toolUseId: "tool-1", stop: true })],
  objectTool: [event("toolUseEvent", { name: "Read", toolUseId: "tool-2", input: { path: "/a" } }), event("toolUseEvent", { name: "Read", toolUseId: "tool-2", input: { path: "/a/b", limit: 3 } }), event("messageStopEvent", {}), event("toolUseEvent", { name: "Read", toolUseId: "tool-2", input: { path: "/a/b", limit: 3 } })],
  objectToolNoStop: [event("toolUseEvent", { name: "Read", toolUseId: "tool-3", input: { z: 1, a: [1, { y: "q" }] } }), event("contextUsageEvent", { contextUsagePercentage: 2 })],
  generatedIds: [event("toolUseEvent", [{ name: "A", input: "{}" }, { name: " B ", input: { k: true } }]), event("toolUseEvent", { name: "C" })],
  twoTools: [text("assistantResponseEvent", "Let me check."), event("toolUseEvent", { name: "A", toolUseId: "x1", input: "{}" }), event("toolUseEvent", { name: "B", toolUseId: "x2", input: '{"q":1}' })],
  missingName: [text("assistantResponseEvent", "before"), event("toolUseEvent", { name: "  ", toolUseId: "bad" }), text("assistantResponseEvent", "after")],
  wrapperString: [event("toolUseEvent", { name: "tool_call", toolUseId: "w1", input: '{"name":"mcp_x",' }), event("toolUseEvent", { name: "tool_call", toolUseId: "w1", input: '"arguments":{"a":1}}' }), event("messageStopEvent", {})],
  wrapperObject: [event("toolUseEvent", { name: "tool_call", toolUseId: "w2", input: { name: "m" } }), event("toolUseEvent", { name: "tool_call", toolUseId: "w2", input: { name: "m", arguments: { b: 2 } } })],
  wrapperMissingArguments: [event("toolUseEvent", { name: "tool_call", toolUseId: "w3", input: { name: "m" } }), event("messageStopEvent", {})],
  wrapperBadJson: [event("toolUseEvent", { name: "tool_call", toolUseId: "w4", input: "{oops" })],
  wrapperMissingInput: [event("toolUseEvent", { name: "tool_call", toolUseId: "w5" })],
  wrapperMixedTypes: [event("toolUseEvent", { name: "tool_call", toolUseId: "w6", input: "{" }), event("toolUseEvent", { name: "tool_call", toolUseId: "w6", input: { a: 1 } })],
  wrapperThenDirect: [event("toolUseEvent", { name: "tool_call", toolUseId: "w7", input: "{}" }), event("toolUseEvent", { name: "Other", toolUseId: "w7", input: "{}" })],
  directThenWrapper: [event("toolUseEvent", { name: "Other", toolUseId: "w8", input: "{}" }), event("toolUseEvent", { name: "tool_call", toolUseId: "w8", input: "{}" })],
  wrapperArrayInput: [event("toolUseEvent", { name: "tool_call", toolUseId: "w9", input: [1] })],
  corrupt: [text("assistantResponseEvent", "a"), event("assistantResponseEvent", { content: "lost" }, { corruptPrelude: true }), text("assistantResponseEvent", "b")],
  rawPayload: [event("assistantResponseEvent", "{not json"), text("assistantResponseEvent", "z")],
  inlineThinking: [text("assistantResponseEvent", "<thinking>plan</thin"), text("assistantResponseEvent", "king>Answer <b> done"), text("assistantResponseEvent", " tail <thi")],
  inlineThinkingOpen: [text("assistantResponseEvent", "pre<thinking>deep "), text("assistantResponseEvent", "thoughts</thinking")],
  escapes: [text("assistantResponseEvent", 'quote " backslash \\ newline \n tab \t ctrl \u0001 é  ')],
  usageFloat: [text("assistantResponseEvent", "x"), event("metadataEvent", { usage: { inputTokens: 1.5, outputTokens: 2 } })],
  percentFloat: [text("assistantResponseEvent", "x".repeat(41)), event("contextUsageEvent", { contextUsagePercentage: 0.37 })],
};
const models = ["claude-sonnet-4.5", "claude-sonnet-5", "gpt-5.6-sol", "glm-5"];
async function runStream(bytes, chunkSize, model, thinkingExpected) {
  const chunks = [];
  for (let offset = 0; offset < bytes.length; offset += chunkSize) chunks.push(bytes.slice(offset, offset + chunkSize));
  const body = new ReadableStream({
    start(controller) {
      for (const chunk of chunks) controller.enqueue(chunk);
      controller.close();
    },
  });
  const response = new KiroStream().transformEventStreamToSSE(new Response(body), model, { thinkingExpected });
  return await response.text();
}
const streams = [];
let modelIndex = 0;
for (const [name, events] of Object.entries(scenarios)) {
  const bytes = Uint8Array.from(events.flatMap((bytes) => [...bytes]));
  const thinkingExpected = name.startsWith("inlineThinking") || name === "reasoning";
  const model = models[modelIndex++ % models.length];
  const whole = await runStream(bytes, Math.max(1, bytes.length), model, thinkingExpected);
  for (const chunkSize of [1, 7, 64]) {
    const split = await runStream(bytes, chunkSize, model, thinkingExpected);
    if (split !== whole) throw new Error(`${name}: chunking changed the output at ${chunkSize}`);
  }
  streams.push({ name, model, thinkingExpected, bytes: hex(bytes), sse: whole });
  if (name === "plain" || name === "inlineThinking") {
    streams.push({ name: `${name}-flipped`, model, thinkingExpected: !thinkingExpected, bytes: hex(bytes), sse: await runStream(bytes, bytes.length || 1, model, !thinkingExpected) });
  }
}

// ── Region and External IdP cases ──
const arns = [null, "", "arn:aws:codewhisperer:eu-central-1:123:profile/X", "ARN:AWS:CODEWHISPERER:US-EAST-1:1:profile/Y", "arn:aws:codewhisperer:ap-south-1:1:p", "arn:aws:other:eu-central-1:1:p", 7];
const storedRegions = [undefined, null, "", "us-east-1", " EU-CENTRAL-1 ", "eu-north-1", "us-west-2", "me-central-1", "evil.com/x", 5];
const regions = [];
for (const profileArn of arns) for (const stored of storedRegions) {
  regions.push([profileArn ?? null, stored ?? null, region.resolveKiroRuntimeRegion({ profileArn, region: stored })]);
}
const hosts = ["us-east-1", "eu-central-1", "ap-south-1"].map((name) => [name, region.kiroRuntimeHost(name)]);
const discovery = storedRegions.map((stored) => [stored ?? null, region.buildKiroProfileDiscoveryRegions(stored)]);
const authMethods = [undefined, null, "external_idp", " EXTERNAL_IDP ", "idc", "builder-id", 3].map((method) => [method ?? null, idp.isExternalIdpAuthMethod(method)]);
const endpoints = [
  undefined, "", "not a url", "http://login.microsoftonline.com/t/oauth2/v2.0/token", "https://login.microsoftonline.com/t/oauth2/v2.0/token",
  "https://LOGIN.MicrosoftOnline.com/t/token?x=1#f", "https://evil.com/login.microsoftonline.com", "https://dev-1.okta.com/oauth2/v1/token", "https://okta.com/token",
  "https://x.amazoncognito.com/oauth2/token", "https://login.microsoftonline.com.evil.com/token", "https://accounts.google.com/o/oauth2/token", " https://sts.windows.net/t/ ",
].map((endpoint) => {
  try {
    return [endpoint ?? null, idp.validateExternalIdpTokenEndpoint(endpoint), null];
  } catch (error) {
    return [endpoint ?? null, null, error.message];
  }
});
const scopes = [undefined, "", " a b ", ["a", " b ", "", 3, "c"], 5].map((scope) => [scope ?? null, idp.normalizeScope(scope)]);
const refreshParams = [
  ["rt", { clientId: "cid", tokenEndpoint: "https://login.microsoftonline.com/t/oauth2/v2.0/token", scope: "api://cid/codewhisperer:conversations offline_access" }],
  ["rt", { client_id: " cid ", token_endpoint: "https://dev.okta.com/t", scopes: ["a", "b c"] }],
  ["", { clientId: "cid", tokenEndpoint: "https://login.microsoftonline.com/t", scope: "s" }],
  ["rt", { tokenEndpoint: "https://login.microsoftonline.com/t", scope: "s" }],
  ["rt", { clientId: "cid", tokenEndpoint: "https://login.microsoftonline.com/t" }],
  ["rt", { clientId: "cid", tokenEndpoint: "https://evil.com/t", scope: "s" }],
  ["r t&=", { clientId: "c+d", tokenEndpoint: "https://login.microsoftonline.com/t", scope: "a b/c:d" }],
].map(([token, data]) => {
  try {
    const built = idp.buildExternalIdpRefreshParams(token, data);
    return [token, data, built.tokenEndpoint, built.body.toString(), null];
  } catch (error) {
    return [token, data, null, null, error.message];
  }
});

// ── Request payloads ──
const conversations = [
  [{ role: "user", content: "hello" }],
  [{ role: "system", content: "be brief" }, { role: "user", content: "hello" }],
  [{ role: "system", content: "s1" }, { role: "system", content: "s2" }, { role: "user", content: [{ type: "text", text: "a" }, { type: "text", text: "b" }] }],
  [{ role: "user", content: "q1" }, { role: "assistant", content: " a1 " }, { role: "user", content: "q2" }],
  [{ role: "user", content: "q1" }, { role: "assistant", content: "a1" }],
  [{ role: "assistant", content: "greeting" }, { role: "user", content: "hi" }],
  [{ role: "user", content: "" }, { role: "assistant", content: "" }, { role: "user", content: "   " }],
  [{ role: "user", content: [{ type: "text", text: "x" }, { text: "untyped" }, { type: "text" }] }, { role: "assistant", content: [{ type: "text", text: "y" }, { type: "text", text: "z" }] }, { role: "user", content: "w" }],
  [{ role: "user", content: "one" }, { role: "user", content: "two" }],
  [],
  [{ role: "developer", content: "dev" }, { role: "user", content: "u" }],
  [{ role: "user", content: "x".repeat(4100) + "é" }],
];
const bodies = [];
for (const messages of conversations) bodies.push({ messages });
bodies.push({ messages: conversations[0], max_tokens: 100, temperature: 0.5, top_p: 0.9 });
bodies.push({ messages: conversations[0], max_completion_tokens: 50, temperature: null });
bodies.push({ messages: conversations[0], max_tokens: 0, top_p: 0 });
bodies.push({ messages: conversations[3], stream: true, model: "ignored", tools: [] });
// Tool, tool-result, image and effort conversations, each with its model.
const lsTool = { type: "function", function: { name: "ls", description: "List files", parameters: { type: "object", properties: { path: { type: "string", additionalProperties: false }, opts: { type: "object", properties: { deep: { type: "boolean" } }, required: [], additionalProperties: {} } }, required: ["path"], additionalProperties: false } } };
const readTool = { name: "read", description: "  ", input_schema: { type: "object", properties: { file: { type: "string" } }, anyOf: [{ required: [] }, { type: "object", additionalProperties: true }] } };
const bareTool = { type: "function", function: { name: "noop" } };
const longDescription = "d".repeat(10001);
const longTool = { type: "function", function: { name: "big", description: longDescription, parameters: { type: "object", properties: {} } } };
const longToolTwo = { type: "function", function: { name: "huge", description: "é".repeat(5000) + "😀".repeat(1), parameters: null } };
const call = (id, name, args) => ({ ...(id === undefined ? {} : { id }), type: "function", function: { name, arguments: args } });
const png = "data:image/png;base64,iVBORw0KGgo=";
const toolBodies = [
  ["claude-sonnet-4-5", { messages: [{ role: "system", content: "sys" }, { role: "user", content: "list files" }, { role: "assistant", content: null, tool_calls: [call("call_1", "ls", '{"path":"."}')] }, { role: "tool", tool_call_id: "call_1", content: "a.txt\nb.txt" }, { role: "user", content: "thanks" }], tools: [lsTool] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "list files" }, { role: "assistant", content: "Let me look.", tool_calls: [call("call_1", "ls", '{"path":"."}')] }, { role: "tool", tool_call_id: "call_1", content: "" }], tools: [lsTool, readTool, bareTool] }],
  ["glm-5", { messages: [{ role: "user", content: "go" }, { role: "assistant", content: "", tool_calls: [call("c1", "ls", { path: "/" }), call(undefined, "ls", "not json"), call("", "read", "  "), call("c4", "read", "[1]"), { type: "function", function: { arguments: "{}" } }] }, { role: "tool", tool_call_id: "c1", content: [{ type: "text", text: "one" }, { type: "text", text: "" }, { type: "image_url", image_url: { url: png } }] }, { role: "tool", tool_call_id: "c4", content: { b: 1, a: [2, { d: 3, c: 4 }] } }, { role: "tool", content: null }] }],
  ["claude-sonnet-4.5", { messages: [{ role: "user", content: [{ type: "text", text: "read x" }] }, { role: "assistant", content: [{ type: "text", text: "Let me" }, { type: "tool_use", id: "tu1", name: "read", input: { file: "x" } }, { type: "tool_use", id: "tu2", name: "read", input: '{"file":"y"}' }] }, { role: "user", content: [{ type: "tool_result", tool_use_id: "tu1", content: [{ type: "text", text: "data" }, { type: "image", source: { media_type: "image/png" } }, { type: "image" }, { z: 1, a: 2, type: "json", "1": "one", "0": "zero" }, {}, null, 7, [] ] }, { type: "tool_result", tool_use_id: "tu2", is_error: true, content: { b: 1, "10": 2, "2": 3, a: 4 } }, { type: "text", text: "go on" }] }] }],
  ["claude-opus-4-20250514", { messages: [{ role: "user", content: "q" }, { role: "assistant", content: [{ type: "tool_use", id: "t1", name: "a", input: {} }] }, { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: "" }, { type: "tool_result", tool_use_id: "t9", content: null }, { type: "tool_result", content: 0 }] }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "tool", tool_call_id: "x", content: "orphan" }, { role: "user", content: "q" }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "hi" }, { role: "tool", tool_call_id: "y", content: "late" }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "hi" }, { role: "assistant", content: "ok" }, { role: "tool", content: "noid" }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "both" }, { role: "assistant", content: null, tool_calls: [call("a", "ls", "{}"), call("b", "ls", "{}")] }, { role: "tool", tool_call_id: "a", content: "ra" }, { role: "assistant", content: "interim" }, { role: "tool", tool_call_id: "b", content: "rb" }, { role: "assistant", content: "final" }], tools: [lsTool] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "both" }, { role: "assistant", content: null, tool_calls: [call("a", "ls", "{}"), call("b", "ls", "{}")] }, { role: "tool", tool_call_id: "a", content: "ra" }, { role: "assistant", content: [{ type: "text", text: " interim " }, { text: "x" }] }, { role: "assistant", content: "more" }, { role: "tool", tool_call_id: "b", content: "rb" }, { role: "user", content: "next" }], tools: [lsTool] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "both" }, { role: "assistant", content: null, tool_calls: [call("a", "ls", "{}"), call("b", "ls", "{}")] }, { role: "tool", tool_call_id: "a", content: "ra" }, { role: "assistant", content: "interim" }, { role: "user", content: [{ type: "tool_result", tool_use_id: "b", content: "rb" }] }, { role: "assistant", content: "done" }, { role: "user", content: "again" }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "both" }, { role: "assistant", content: null, tool_calls: [call("a", "ls", "{}")] }, { role: "tool", tool_call_id: "a", content: "ra" }, { role: "assistant", content: "interim" }, { role: "user", content: [{ type: "tool_result", tool_use_id: "b", content: "rb" }, { type: "text", text: "real" }] }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "use big" }], tools: [longTool, longToolTwo, lsTool] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "use big" }, { role: "assistant", content: "sure" }, { role: "user", content: "again" }], tools: [longTool] }],
  ["claude-sonnet-4-5", { messages: [{ role: "assistant", content: "hi" }], tools: [longTool, bareTool] }],
  ["claude-sonnet-4-5", { messages: [], tools: [lsTool] }],
  ["claude-sonnet-4-5", { messages: [{ role: "assistant", content: null, tool_calls: [call("z", "ls", "{}")] }, { role: "tool", tool_call_id: "z", content: "r" }], tools: [lsTool] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: [{ type: "text", text: "see" }, { type: "image_url", image_url: { url: png } }, { type: "image_url", image_url: { url: "https://x/y.png" } }, { type: "image_url", image_url: { url: "data:image/webp;base64,AAA,BBB" } }, { type: "image_url", image_url: { url: "data:;base64," } }, { type: "image", source: { type: "base64", media_type: "image/gif", data: "R0lG" } }, { type: "image", source: { type: "base64", data: "" } }, { type: "image", source: { type: "base64", media_type: "", data: "Zm9v" } }, { type: "image", image: "data:image/jpeg;base64,/9j/" }, { type: "image", image: "nope" }] }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: [{ type: "image_url", image_url: { url: png } }] }, { role: "assistant", content: "nice" }, { role: "user", content: [{ type: "image_url", image_url: { url: "data:image/x;base64,QQ" } }] }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: [{ type: "text", text: "first" }, { type: "image_url", image_url: { url: png } }] }, { role: "user", content: "second" }, { role: "assistant", content: null, tool_calls: [call("q", "ls", "{}")] }, { role: "tool", tool_call_id: "q", content: "r" }, { role: "user", content: [{ type: "image_url", image_url: { url: png } }] }, { role: "user", content: "after" }] }],
  ["glm-5", { messages: [{ role: "user", content: [{ type: "text", text: "see" }, { type: "image_url", image_url: { url: png } }] }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "x" }, { role: "assistant", content: "y", tool_calls: [] }, { role: "user", content: "z" }], tools: [] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "x" }, { role: "assistant", content: null, tool_calls: [call("k", "ls", "{}")] }, { role: "tool", tool_call_id: "k", content: [{ type: "text", text: "part" }, { type: "image", source: { type: "base64", media_type: "image/png", data: "QUJD" } }] }, { role: "system", content: [{ type: "text", text: "late system" }] }] }],
  ["claude-sonnet-4-5", { messages: [{ role: "user", content: "x" }, { role: "assistant", content: null, tool_calls: [call("k", "ls", "{}")] }, { role: "assistant", content: null, tool_calls: [call("m", "read", "{}")] }, { role: "tool", tool_call_id: "k", content: "rk" }, { role: "tool", tool_call_id: "m", content: "rm" }] }],
  ["claude-sonnet-5", { messages: [{ role: "user", content: "think" }], reasoning_effort: "high", max_tokens: 200000, temperature: 0.2, top_p: 0.5 }],
  ["claude-opus-5", { messages: [{ role: "user", content: "think" }], thinking: { type: "enabled", budget_tokens: 16000 }, max_tokens: 500.7, top_p: 0.5 }],
  ["claude-sonnet-5-thinking", { messages: [{ role: "user", content: "think" }], tools: [longTool] }],
  ["claude-opus-5", { messages: [{ role: "user", content: "think" }], reasoning_effort: "max" }],
  ["claude-opus-5", { messages: [{ role: "user", content: "think" }], output_config: { effort: "XHIGH" }, max_tokens: "300" }],
  ["claude-opus-5", { messages: [{ role: "user", content: "think" }], thinking: { type: "enabled", budget_tokens: "40000" }, max_tokens: 0, temperature: 1 }],
  ["claude-sonnet-5", { messages: [{ role: "user", content: "think" }], thinking: { type: "adaptive" }, max_completion_tokens: 2048, temperature: 0.1 }],
  ["claude-sonnet-5", { messages: [{ role: "user", content: "think" }], reasoning_effort: "minimal" }],
  ["claude-sonnet-5", { messages: [{ role: "user", content: "think" }], reasoning_effort: "bogus", thinking: { type: "enabled", budget_tokens: 100 } }],
  ["gpt-5.6-sol", { messages: [{ role: "user", content: "think" }], reasoning_effort: "minimal", temperature: 0.3 }],
  ["gpt-5.6-terra", { messages: [{ role: "user", content: "think" }], output_config: { effort: "max" }, max_tokens: 10 }],
  ["claude-sonnet-4.5", { messages: [{ role: "user", content: "think" }], reasoning_effort: "high", temperature: 0.3 }],
];
const payloadModels = ["claude-sonnet-4-5", "claude-sonnet-4.5", "claude-opus-4-20250514", "glm-5", "claude-3-7-sonnet", "claude-haiku-4-10"];
const credentials = [{}, { providerSpecificData: { profileArn: "arn:aws:codewhisperer:us-east-1:1:profile/P" } }];
const payloads = [];
bodies.forEach((body, index) => {
  const model = payloadModels[index % payloadModels.length];
  const credential = credentials[index % credentials.length];
  const profileArn = credential.providerSpecificData?.profileArn ?? null;
  payloads.push({ model, body, profileArn, preCompression: false, payload: buildKiroPayload(model, structuredClone(body), true, credential) });
  const withOriginal = { ...credential, _preCompressionBody: structuredClone(body) };
  payloads.push({ model, body, profileArn, preCompression: true, payload: buildKiroPayload(model, structuredClone(body), true, withOriginal) });
});
toolBodies.forEach(([model, body], index) => {
  const credential = credentials[index % credentials.length];
  const profileArn = credential.providerSpecificData?.profileArn ?? null;
  payloads.push({ model, body, profileArn, preCompression: false, payload: buildKiroPayload(model, structuredClone(body), true, credential) });
});

// ── chatCore's Kiro tool sanitizer ──
const sanitizerCases = [
  [{ toolSpecification: { name: "short", description: "d", inputSchema: { json: { type: "object", properties: { a: { anyOf: [{ type: "string" }], $ref: "#/x", items: [{ not: {}, required: [] }, 3] } }, $defs: {}, if: {}, then: {}, else: {} } } } }],
  [{ toolSpecification: { name: "n".repeat(64), inputSchema: { json: { type: "object", required: ["a"], properties: {} } } } }, { toolSpecification: { name: "mcp__server__" + "very_long_tool_name_".repeat(4), description: "x", inputSchema: { json: { type: "object", required: null } } } }, { toolSpecification: { name: "é".repeat(70), inputSchema: { json: [1] } } }],
  [{ toolSpecification: { name: "x", inputSchema: {} } }, { other: 1 }, null, { toolSpecification: { inputSchema: { json: { unevaluatedProperties: false, contentEncoding: "b", contentMediaType: "c", $schema: "s", $id: "i", definitions: {}, unevaluatedItems: 1, oneOf: [], allOf: [] } } } }],
].map((tools) => {
  const { tools: sanitized, nameMap } = sanitizeKiroTools(structuredClone(tools));
  return { tools, sanitized, nameMap: [...nameMap.entries()] };
});
const modelErrors = ["claude-x-agentic", "auto-kiro", "glm-5-thinking", "claude[1m]"].map((model) => {
  try {
    buildKiroPayload(model, { messages: conversations[0] }, true, {});
    return [model, null];
  } catch (error) {
    return [model, error.message];
  }
});

writeFileSync(process.argv[3], JSON.stringify({ now: NOW, frames, crc, queueOps, streams, regions, hosts, discovery, authMethods, endpoints, scopes, refreshParams, payloads, modelErrors, sanitizerCases }));
console.log("ok", frames.length, streams.length, regions.length, payloads.length);
