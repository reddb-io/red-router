// Legacy Vertex AI account (open-sse/executors/vertex.ts and
// open-sse/config/vertexModels.ts): the service-account checks
// (parseSAFromApiKey, looksLikeServiceAccountJson, isExpressApiKey), the
// token mint and its cache (getAccessToken), the request URLs (buildUrl,
// buildHeaders) and the request and answer shaping of execute.
//
// vertex.ts imports jose and the executor base, which the oracle does not
// install: the functions are cut out of the source by name and run with
// Node's type stripping beside stand-ins. The jose stand-in records the
// claims and protected header SignJWT is given and returns a fixed string,
// so the oracle pins what is signed; the signature itself is RS256 over
// those bytes. fetch is a recorder and the clock is fixed.
// argv[2] is the legacy checkout root, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.argv[2];
const read = (path) => readFileSync(join(root, path), "utf8").replace(/\r\n/g, "\n");

function cut(source, name) {
  const start = source.search(new RegExp(`(export )?(async )?function ${name}\\(`));
  if (start < 0) throw new Error(`function ${name} not found`);
  const end = source.indexOf("\n}", start);
  return source.slice(start, end + 2).replace(/^export /, "");
}

function cutConst(source, name) {
  const start = source.search(new RegExp(`(export )?const ${name}\\b`));
  if (start < 0) throw new Error(`const ${name} not found`);
  const end = source.indexOf(";\n", start);
  return source.slice(start, end + 1).replace(/^export /, "");
}

function cutMethod(source, signature) {
  const start = source.indexOf(`  ${signature}(`);
  if (start < 0) throw new Error(`method ${signature} not found`);
  const end = source.indexOf("\n  }\n", start);
  return source.slice(start, end + 4);
}

const dir = join(tmpdir(), "red-router-oracle", "track-ss-vertex");
mkdirSync(dir, { recursive: true });
const write = (name, text) => {
  writeFileSync(join(dir, name), text);
  return pathToFileURL(join(dir, name)).href;
};

write("vertexModels.ts", read("open-sse/config/vertexModels.ts").replace(/^import type .*$/m, "type RegistryModel = any;"));
const vertex = read("open-sse/executors/vertex.ts");
const moduleUrl = write(
  "vertex.ts",
  [
    'import { getVertexModelTransport, normalizeVertexModelId } from "./vertexModels.ts";',
    "type ServiceAccount = any;",
    "type VertexUrlCredentials = any;",
    "type ExecuteInput = any;",
    "const signed: any[] = [];",
    "let signCount = 0;",
    "async function importPKCS8(pem: string, alg: string) { return { pem, alg }; }",
    "class SignJWT {",
    "  payload: any; header: any;",
    "  constructor(payload: any) { this.payload = payload; }",
    "  setProtectedHeader(header: any) { this.header = header; return this; }",
    "  async sign(key: any) { signCount += 1; signed.push({ payload: this.payload, header: this.header, key }); return `assertion-stub-${signCount}`; }",
    "}",
    "const PROVIDERS = { vertex: {} };",
    "class BaseExecutor {",
    "  constructor(_id: string, _config: unknown) {}",
    "  async execute(input: any) { return (globalThis as any).__baseExecute(input); }",
    "}",
    cutConst(vertex, "TOKEN_CACHE"),
    cutConst(vertex, "VERTEX_OAUTH_SCOPES"),
    ...["parseSAFromApiKey", "looksLikeServiceAccountJson", "isExpressApiKey", "getAccessToken", "isPartnerModel", "isClaudeModel", "isMistralModel", "configuredVertexProjectId", "projectIdFromServiceAccount", "encodeOpaqueApiKey", "buildExpressGeminiUrl", "buildProjectScopedVertexUrl"].map((name) => cut(vertex, name)),
    cutConst(vertex, "VERTEX_ONE_HOUR_TTL_UNSUPPORTED"),
    ...["downgradeUnsupportedVertexClaudeTtl", "toAnthropicBody", "synthesizeClaudeSse"].map((name) => cut(vertex, name)),
    "class VertexExecutor extends BaseExecutor {",
    '  constructor() { super("vertex", PROVIDERS.vertex); }',
    cutMethod(vertex, "async execute"),
    cutMethod(vertex, "buildUrl"),
    cutMethod(vertex, "buildHeaders"),
    "}",
    "export { signed, TOKEN_CACHE, VERTEX_OAUTH_SCOPES, parseSAFromApiKey, looksLikeServiceAccountJson, isExpressApiKey, getAccessToken, VertexExecutor };",
  ].join("\n")
);
const legacy = await import(moduleUrl);
const models = await import(pathToFileURL(join(dir, "vertexModels.ts")).href);

let now = 1_800_000_000_000;
Date.now = () => now;
const fetches = [];
let nextAnswer = null;
globalThis.fetch = async (url, init) => {
  fetches.push({ url: String(url), method: init?.method, headers: init?.headers, body: String(init?.body ?? "") });
  const answer = nextAnswer ?? { status: 200, body: { access_token: "ya29.minted", expires_in: 3599, token_type: "Bearer" } };
  return new Response(typeof answer.body === "string" ? answer.body : JSON.stringify(answer.body), { status: answer.status, headers: { "content-type": "application/json" } });
};
const caught = async (run) => {
  try {
    return { value: await run() };
  } catch (error) {
    return { error: error instanceof Error ? error.message : String(error) };
  }
};

const cases = [];
const account = { type: "service_account", project_id: "sa-project", private_key_id: "kid-123", private_key: "-----BEGIN PRIVATE KEY-----\nstub\n-----END PRIVATE KEY-----\n", client_email: "svc@sa-project.iam.gserviceaccount.com" };

for (const input of [JSON.stringify(account), "  " + JSON.stringify(account) + "\n", "AIzaSyExpressKey", "  ", "", "[1,2]", '"quoted"', "42", "null", "{}", "{not json", "AQ.Ab8RN6express"]) {
  cases.push({ kind: "credential-kind", input, looksLikeServiceAccountJson: legacy.looksLikeServiceAccountJson(input), isExpressApiKey: legacy.isExpressApiKey(input) });
}

for (const input of ["{not json", '{"web":{"client_id":"x"}}', '{"installed":{"client_id":"x"}}', '{"client_email":"a@b"}', '{"private_key":"k"}', "{}", '{"client_email":"","private_key":"k"}']) {
  const outcome = await caught(async () => legacy.getAccessToken(legacy.parseSAFromApiKey(input)));
  cases.push({ kind: "parse-error", input, error: outcome.error });
}

// The mint at a fixed clock: the signed claims and header, the exchange.
fetches.length = 0;
legacy.signed.length = 0;
const minted = await legacy.getAccessToken(account);
cases.push({
  kind: "mint",
  name: "mint",
  nowMs: now,
  clientEmail: account.client_email,
  privateKeyId: account.private_key_id,
  scopes: legacy.VERTEX_OAUTH_SCOPES,
  payload: legacy.signed[0].payload,
  header: legacy.signed[0].header,
  assertionStub: "assertion-stub-1",
  exchange: { url: fetches[0].url, method: fetches[0].method, headers: fetches[0].headers, body: fetches[0].body },
  token: minted,
  cachedExpiresAtMs: legacy.TOKEN_CACHE.get(account.client_email).expiresAt,
});

// The cache: an hour from the mint whatever expires_in says, reused until
// 60 seconds before that.
const cacheAccount = { ...account, client_email: "cache@sa-project.iam.gserviceaccount.com" };
nextAnswer = { status: 200, body: { access_token: "ya29.first", expires_in: 120 } };
const start = now;
const steps = [];
for (const offset of [0, 1_000, 3_600_000 - 60_001, 3_600_000 - 60_000]) {
  now = start + offset;
  const before = fetches.length;
  const token = await legacy.getAccessToken(cacheAccount);
  steps.push({ offsetMs: offset, fetched: fetches.length > before, token });
  nextAnswer = { status: 200, body: { access_token: "ya29.second", expires_in: 3599 } };
}
now = start;
cases.push({ kind: "cache", name: "cache", steps, expiresAtMs: legacy.TOKEN_CACHE.get(cacheAccount.client_email).expiresAt - start });

// Exchange failures.
for (const [name, answer] of [
  ["rejected", { status: 400, body: '{"error":"invalid_grant","error_description":"Invalid JWT Signature."}' }],
  ["no-token", { status: 200, body: { token_type: "Bearer" } }],
]) {
  nextAnswer = answer;
  const outcome = await caught(async () => legacy.getAccessToken({ ...account, client_email: `${name}@sa-project.iam.gserviceaccount.com` }));
  cases.push({ kind: "exchange-error", name, error: outcome.error });
}
nextAnswer = null;

// Model ids and transports.
for (const model of ["gemini-2.5-pro", "vertex/gemini-2.5-flash", "vp/claude-opus-4-5", "google/gemini-2.5-pro", "anthropic/claude-sonnet-4-5", "mistralai/mistral-medium-3", "publishers/google/models/gemini-2.5-pro", "projects/p/locations/us-east5/publishers/anthropic/models/claude-opus-4-1@20250805", "meta/models/llama-4-maverick", "grok-4.3", "xai/grok-4.6", "deepseek-v3.2-maas", "qwen3-coder", "llama-3.3-70b", "glm-5-maas", "gpt-oss-120b-maas", "kimi-k2", "minimax-m2", "deepseek-ai/deepseek-v3.2-maas", "mistral-small-2503", "Claude-Haiku-4-5", " gemini-2.5-flash ", "codestral-2"]) {
  cases.push({ kind: "model", model, normalized: models.normalizeVertexModelId(model), transport: models.getVertexModelTransport(model), targetFormat: models.getVertexModelTargetFormat(model), express: models.isVertexExpressModel(model) });
}

// Request URLs and headers.
const executor = new legacy.VertexExecutor();
const credentialSets = {
  sa: { apiKey: JSON.stringify(account) },
  saConfigured: { apiKey: JSON.stringify(account), providerSpecificData: { projectId: "configured", region: "europe-west4" } },
  saNoProject: { apiKey: JSON.stringify({ ...account, project_id: undefined }), providerSpecificData: { project: "alt-project" } },
  saNothing: { apiKey: JSON.stringify({ ...account, project_id: undefined }) },
  express: { apiKey: "AIza/Express+Key=" },
  expressProject: { apiKey: "AIza/Express+Key=", providerSpecificData: { projectId: "express-project", region: "asia-northeast1" } },
  expressConnectionProject: { apiKey: "AIzaKey", projectId: "connection-project" },
  bearer: { accessToken: "ya29.given", providerSpecificData: { projectId: "bearer-project" } },
};
for (const [set, credentials] of Object.entries(credentialSets)) {
  for (const model of ["gemini-2.5-pro", "claude-opus-4-5", "mistral-medium-3", "xai/grok-4.6", "deepseek-v3.2-maas"]) {
    for (const stream of [false, true]) {
      const outcome = await caught(async () => executor.buildUrl(model, stream, 0, credentials));
      cases.push({ kind: "url", set, credentials, model, stream, url: outcome.value, error: outcome.error });
    }
  }
}
for (const [credentials, stream] of [[{ accessToken: "ya29.given" }, true], [{ accessToken: "ya29.given" }, false], [{ apiKey: "AIzaKey" }, true], [{}, false]]) {
  cases.push({ kind: "headers", credentials, stream, headers: executor.buildHeaders(credentials, stream) });
}

// execute: the body the base executor receives and the answer it returns.
const claudeAnswer = { id: "msg_1", type: "message", role: "assistant", model: "claude-opus-4-5", content: [{ type: "thinking", thinking: "hmm" }, { type: "text", text: "Hello" }, { type: "tool_use", id: "toolu_1", name: "get", input: { q: 1 } }, { type: "text", text: "" }], stop_reason: "tool_use", stop_sequence: null, usage: { input_tokens: 10, output_tokens: 5, cache_read_input_tokens: 2 } };
const executeCases = [
  { name: "claude-messages", model: "vertex/claude-opus-4-5", stream: false, body: { model: "claude-opus-4-5", max_tokens: 100, messages: [{ role: "user", content: [{ type: "text", text: "hi", cache_control: { type: "ephemeral", ttl: "1h" } }] }] } },
  { name: "claude-ttl-legacy-model", model: "claude-3-5-sonnet-v2@20241022", stream: false, body: { model: "x", anthropic_version: "custom", system: [{ type: "text", text: "s", cache_control: { type: "ephemeral", ttl: "1h" } }], messages: [{ role: "user", content: [{ type: "text", text: "hi", cache_control: { type: "ephemeral", ttl: "1h" } }] }], tools: [{ name: "t", input_schema: {}, cache_control: { type: "ephemeral", ttl: "1h" } }] } },
  { name: "claude-gemini-shaped", model: "claude-sonnet-4-5", stream: false, body: { contents: [{ role: "user", parts: [{ text: "a" }, { text: "b" }] }, { role: "model", parts: [{ text: "c" }] }], systemInstruction: { parts: [{ text: "sys" }] }, generationConfig: { maxOutputTokens: 77 } } },
  { name: "claude-stream-synthesized", model: "claude-opus-4-5", stream: true, body: { model: "claude-opus-4-5", max_tokens: 10, messages: [{ role: "user", content: "hi" }] }, answer: claudeAnswer },
  { name: "claude-stream-minimal", model: "claude-opus-4-5", stream: true, body: { messages: [{ role: "user", content: "hi" }], max_tokens: 1 }, answer: { content: [] } },
  { name: "gemini-model-normalized", model: "vertex/gemini-2.5-pro", stream: true, body: { model: "google/gemini-2.5-pro", contents: [] } },
  { name: "maas-model-normalized", model: "grok-4.3", stream: false, body: { model: "grok-4.3", messages: [] } },
];
for (const entry of executeCases) {
  let received = null;
  globalThis.__baseExecute = async (input) => {
    received = { model: input.model, body: structuredClone(input.body), stream: input.stream };
    const answer = entry.answer ?? { ok: true };
    return { response: new Response(JSON.stringify(answer), { status: 200, headers: { "content-type": "application/json" } }) };
  };
  const result = await executor.execute({ model: entry.model, body: structuredClone(entry.body), stream: entry.stream, credentials: { accessToken: "ya29.given" }, log: null });
  const response = result.response;
  cases.push({ kind: "execute", name: entry.name, model: entry.model, stream: entry.stream, input: entry.body, sent: received, answerContentType: response.headers.get("content-type"), answer: await response.text() });
}

writeFileSync(process.argv[3], JSON.stringify({ cases }, null, 1) + "\n");
console.log(`vertex: ${cases.length} cases`);
