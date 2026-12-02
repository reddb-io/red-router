// Legacy Qoder executors: the global DashScope-compatible path
// (open-sse/executors/qoder.ts: QoderExecutor.execute for a non-PAT token,
// transformRequest with sanitizeQwenThinkingToolChoice, the DashScope headers
// of getQoderDashscopeCompatHeaders and unwrapQoderEnvelope) and the China
// agent-chat path (open-sse/executors/qoder-cn.ts with qoderCnEncoding,
// qoderCnCosy, qoderCnRequest, qoderCnModels and qoderCnSse).
//
// crypto.randomUUID and the clock are pinned, so request ids, the COSY AES key
// and the stream ids are deterministic; the RSA-wrapped AES key is random
// (PKCS#1 v1.5 padding), so the oracle records it with the signature it was
// signed into, and pins the raw RSA operation on a fixed padded block.
// process.platform and process.arch are pinned for the runtime-derived
// DashScope identity. argv[2] is the legacy checkout URL, argv[3] the output.
import crypto from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { syncBuiltinESMExports } from "node:module";

const root = process.argv[2];
const NOW = Date.UTC(2026, 0, 1, 0, 0, 0);
Date.now = () => NOW;
let uuidCounter = 0;
crypto.randomUUID = () => {
  uuidCounter += 1;
  const hex = uuidCounter.toString(16).padStart(12, "0");
  return `00000000-0000-4000-8000-${hex}`;
};
syncBuiltinESMExports();
Object.defineProperty(process, "platform", { value: "linux" });
Object.defineProperty(process, "arch", { value: "x64" });
console.warn = () => {};
console.log = () => {};
const resetUuid = () => {
  uuidCounter = 0;
};

const { encodeQoderCnBody } = await import(`${root}/open-sse/services/qoderCnEncoding.ts`);
const { buildQoderCnCosyHeaders } = await import(`${root}/open-sse/services/qoderCnCosy.ts`);
const { buildQoderCnRequest } = await import(`${root}/open-sse/services/qoderCnRequest.ts`);
const { wrapQoderCnSse } = await import(`${root}/open-sse/services/qoderCnSse.ts`);
const { clearQoderCnModelCacheForTest } = await import(`${root}/open-sse/services/qoderCnModels.ts`);
// The executors import the shared BaseExecutor (and through it the provider
// registry); they are copied with a stub base and constants, their other
// relative imports pointing back at the legacy tree.
const stubDir = join(tmpdir(), "red-router-oracle", "qoder");
mkdirSync(stubDir, { recursive: true });
writeFileSync(
  join(stubDir, "base.ts"),
  [
    "export class BaseExecutor { constructor(provider: string, config: unknown) { (this as any).provider = provider; (this as any).config = config; } }",
    "export function mergeUpstreamExtraHeaders(headers: Record<string, string>, extra: Record<string, string> | null | undefined) { if (extra) Object.assign(headers, extra); }",
    'export function setUserAgentHeader(headers: Record<string, string>, value: string) { headers["User-Agent"] = value; }',
    "",
  ].join("\n")
);
writeFileSync(
  join(stubDir, "constants.ts"),
  'export const PROVIDERS: Record<string, unknown> = { qoder: {}, "qoder-cn": {} };\n'
);
const copyExecutor = (name) => {
  const source = readFileSync(new URL(`${root}/open-sse/executors/${name}`), "utf8")
    .replace(/from "\.\/base\.ts"/g, () => `from "${pathToFileURL(join(stubDir, "base.ts")).href}"`)
    .replace(/from "\.\.\/config\/constants\.ts"/g, () => `from "${pathToFileURL(join(stubDir, "constants.ts")).href}"`)
    .replace(/from "\.\.\/([^"]+)"/g, (_, rest) => `from "${root}/open-sse/${rest}"`);
  writeFileSync(join(stubDir, name), source);
  return pathToFileURL(join(stubDir, name)).href;
};
const { QoderCnExecutor } = await import(copyExecutor("qoder-cn.ts"));
const qoder = await import(copyExecutor("qoder.ts"));
const { getQoderDashscopeCompatHeaders } = await import(
  `${root}/open-sse/config/providerHeaderProfiles.ts`
);

const text = new TextEncoder();
const decoder = new TextDecoder();

// ── Encode=1 body transform ──
const encode = [
  "",
  "a",
  "ab",
  "abc",
  "hello world",
  JSON.stringify({ messages: [{ role: "user", content: "你好" }] }),
  "x".repeat(301),
].map((plain) => ({ plain, encoded: decoder.decode(encodeQoderCnBody(text.encode(plain))) }));

// ── COSY signing ──
const QODER_RSA_PUBLIC_KEY = `-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDA8iMH5c02LilrsERw9t6Pv5Nc
4k6Pz1EaDicBMpdpxKduSZu5OANqUq8er4GM95omAGIOPOh+Nx0spthYA2BqGz+l
6HRkPJ7S236FZz73In/KVuLnwI8JJ2CbuJap8kvheCCZpmAWpb/cPx/3Vr/J6I17
XcW+ML9FoCI6AOvOzwIDAQAB
-----END PUBLIC KEY-----`;
const block = Buffer.alloc(128);
block[1] = 2;
for (let index = 2; index < 128 - 17; index += 1) block[index] = (index * 37) % 255 || 1;
block[128 - 17] = 0;
Buffer.from("0123456789abcdef").copy(block, 128 - 16);
const rsaRaw = {
  block: block.toString("hex"),
  encrypted: crypto
    .publicEncrypt({ key: QODER_RSA_PUBLIC_KEY, padding: crypto.constants.RSA_NO_PADDING }, block)
    .toString("hex"),
};
const signing = [
  {
    url: "https://gateway.qoder.com.cn/algo/api/v2/service/pro/sse/agent_chat_generation?FetchKeys=llm_model_result&AgentId=agent_common&Encode=1",
    body: "encoded-body",
    credential: {
      authToken: "dt-device-token",
      userId: "user-1",
      machineId: "11111111-2222-4333-8444-555555555555",
      email: "ada@example.com",
    },
  },
  {
    url: "https://gateway.qoder.com.cn/algo/api/v2/model/list",
    body: "",
    credential: { authToken: "jt-job-token", userId: "user-2" },
  },
].map(({ url, body, credential }) => {
  resetUuid();
  const headers = buildQoderCnCosyHeaders(text.encode(body), url, credential);
  return { url, body, credential, headers };
});

// ── Agent-chat request ──
const modelConfig = {
  key: "qmodel",
  display_name: "Qwen3.7-Plus",
  enable: true,
  max_input_tokens: 10,
  max_output_tokens: 4096,
  is_reasoning: true,
  source: "system",
  context_config: [{ tokenCount: "32K" }, { token_count: 1000000 }, { max_input_tokens: "5" }],
};
const requests = [
  {
    body: {
      messages: [
        { role: "system", content: "Be brief." },
        { role: "developer", content: [{ type: "text", text: "Dev note" }] },
        { role: "user", content: "Hello there" },
      ],
      max_tokens: 100,
    },
    config: { ...modelConfig, max_input_tokens: 100000, context_config: undefined },
  },
  {
    body: {
      messages: [
        { role: "user", content: [{ type: "text", text: "Look" }, { type: "image_url", image_url: { url: "https://example.com/a.png" } }] },
        { role: "assistant", content: null, tool_calls: [{ id: "c1", type: "function", function: { name: "f", arguments: "{}" } }] },
        { role: "tool", tool_call_id: "c1", content: "result" },
      ],
      tools: [{ type: "function", function: { name: "f", parameters: { type: "object" } } }],
      max_completion_tokens: 9000,
    },
    config: modelConfig,
  },
  {
    body: { messages: [{ role: "user", content: "中文测试".repeat(40) }] },
    config: { ...modelConfig, max_output_tokens: 0 },
  },
].map(({ body, config }) => {
  resetUuid();
  const { payload, plaintext } = buildQoderCnRequest("qmodel", body, config, "user-1");
  return { body, config, payload, plaintextLength: plaintext.byteLength };
});
const requestErrors = [
  { messages: [{ role: "system", content: "only system" }] },
  { messages: [{ role: "user", content: [{ type: "file", file: {} }] }] },
  { messages: [{ role: "user", content: [{ type: "image_url", image_url: { url: "http://example.com/a.png" } }] }] },
  { messages: [{ role: "system", content: [{ type: "image_url", image_url: { url: "https://example.com/a.png" } }] }, { role: "user", content: "x" }] },
  { messages: [] },
].map((body) => {
  try {
    buildQoderCnRequest("qmodel", body, modelConfig, "user-1");
    return { body, error: null };
  } catch (error) {
    return { body, error: error.message };
  }
});

// ── Envelope SSE translation ──
const envelope = (value) => `data: ${JSON.stringify(value)}\n\n`;
const ok = (body) => envelope({ statusCodeValue: 200, body: typeof body === "string" ? body : JSON.stringify(body) });
const chunk = (delta, extra = {}) => ({ id: "cn-1", created: 7, model: "qmodel", choices: [{ index: 0, delta, ...extra }] });
const streams = {
  text: [
    ok(chunk({ role: "assistant", content: "Hel" })),
    ok(chunk({ content: "lo" })),
    ok(chunk({}, { finish_reason: "stop" })),
    ok({ ...chunk({}), choices: [], usage: { input_tokens: 5, output_tokens: 2, cache_read_input_tokens: 1 } }),
    "data: [DONE]\n\n",
  ].join(""),
  reasoningAndTools: [
    ok(chunk({ reasoning_content: "think" })),
    ok(chunk({ tool_calls: [{ index: 0, id: "call_1", type: "function", function: { name: "lookup", arguments: "" } }] })),
    ok(chunk({ tool_calls: [{ index: 0, function: { arguments: "{\"q\":1}" } }] })),
    ok(chunk({ finish_reason: "tool_calls" })),
    ok("[DONE]"),
  ].join(""),
  firstFrameError: envelope({ statusCodeValue: 429, body: "slow down" }),
  quota: envelope({ statusCodeValue: 500, body: JSON.stringify({ code: "112", message: "quota" }) }),
  invalidStatus: envelope({ statusCodeValue: 302, body: "moved" }),
  midStreamError: [ok(chunk({ content: "partial" })), envelope({ statusCodeValue: 503, body: "busy" })].join(""),
  noFinish: ok(chunk({ content: "cut" })),
  finishNoDone: [ok(chunk({ content: "end" })), ok(chunk({}, { finish_reason: "length" }))].join(""),
  usageAndFinish: [
    ok(chunk({ content: "x" })),
    ok({ ...chunk({}, { finish_reason: "stop" }), usage: { prompt_tokens: 3, completion_tokens: 4, reasoning_tokens: 1 } }),
    ok(chunk({ content: "ignored after terminal" })),
  ].join(""),
  malformed: "data: {not json\n\n",
  crlf: ok(chunk({ content: "crlf" })).replace(/\n\n$/, "\r\n\r\n") + "data: [DONE]\r\n\r\n",
};
const translated = {};
for (const [name, body] of Object.entries(streams)) {
  const response = await wrapQoderCnSse(new Response(body, { status: 200 }), "qoder-cn/qmodel");
  translated[name] = { input: body, status: response.status, output: await response.text() };
}
const httpError = await wrapQoderCnSse(new Response("nope", { status: 401 }), "qoder-cn/qmodel");
translated.httpError = { input: null, status: httpError.status, output: await httpError.text() };

// ── The CN executor end to end, non-streaming fold ──
const catalog = { chat: [{ ...modelConfig, max_input_tokens: 100000, context_config: undefined }] };
const executor = async (stream, sse) => {
  clearQoderCnModelCacheForTest();
  resetUuid();
  const calls = [];
  const fetchImpl = async (url, init) => {
    calls.push({ url, method: init.method });
    if (url.includes("/model/list")) return new Response(JSON.stringify(catalog), { status: 200 });
    return new Response(sse, { status: 200 });
  };
  const result = await new QoderCnExecutor(fetchImpl).execute({
    model: "qmodel",
    body: { messages: [{ role: "user", content: "hi" }], stream },
    stream,
    credentials: {
      accessToken: "dt-device-token",
      email: "ada@example.com",
      providerSpecificData: { userId: "user-1", machineId: "11111111-2222-4333-8444-555555555555" },
    },
  });
  const headers = { ...result.headers };
  delete headers.Authorization;
  delete headers["Cosy-Key"];
  return { stream, calls, status: result.response.status, output: await result.response.text(), headers };
};
const executions = {
  folded: await executor(false, streams.text),
  foldedTools: await executor(false, streams.reasoningAndTools),
  foldedNoFinish: await executor(false, streams.noFinish),
  streamed: await executor(true, streams.text),
};

// ── Global Qoder: DashScope request, headers and envelope ──
const realFetch = globalThis.fetch;
const intl = [];
for (const [model, body, credentials] of [
  ["qwen3.6-plus", { messages: [{ role: "user", content: "hi" }], stream: true, thinking: { type: "enabled" }, tool_choice: "required" }, { apiKey: "sk-dash" }],
  ["vision-model", { messages: [{ role: "user", content: "hi" }], enable_thinking: true, tool_choice: { type: "function", function: { name: "f" } } }, { accessToken: "oauth-token" }],
  ["qwen3.7-max", { messages: [{ role: "user", content: "hi" }], tool_choice: "required" }, { apiKey: " sk-trim ", resourceUrl: "portal.example.com" }],
]) {
  let captured = null;
  globalThis.fetch = async (url, init) => {
    captured = { url, headers: init.headers, body: JSON.parse(init.body) };
    return new Response(ok(chunk({ content: "x" })), { status: 200 });
  };
  await new qoder.QoderExecutor().execute({ model, body, stream: true, credentials, upstreamExtraHeaders: null });
  intl.push({ model, body, credentials, request: captured });
}
globalThis.fetch = realFetch;
const envelopes = [];
for (const body of [
  envelope({ statusCodeValue: 200, body: "{}" }) + "data: [DONE]\n\n",
  envelope({ statusCodeValue: 401, body: "bad key" }),
  envelope({ statusCodeValue: 302, body: "moved" }),
  envelope({ statusCodeValue: 500, body: "x".repeat(300) }),
  envelope({ statusCodeValue: 429 }),
  "data: {broken\n\n",
  "data: [DONE]\n\n",
  "",
]) {
  const response = await qoder.__test__.unwrapQoderEnvelope(new Response(body, { status: 200 }));
  envelopes.push({ input: body, status: response.status, output: await response.text() });
}

writeFileSync(
  process.argv[3],
  `${JSON.stringify(
    {
      encode,
      rsaRaw,
      signing,
      requests,
      requestErrors,
      translated,
      executions,
      dashscopeHeaders: getQoderDashscopeCompatHeaders(),
      intl,
      envelopes,
    },
    null,
    1
  )}\n`
);
