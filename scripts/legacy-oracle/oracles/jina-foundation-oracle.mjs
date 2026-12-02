// Legacy `/v1/classify` and `/v1/segment`: the `v1ClassifySchema` and
// `v1SegmentSchema` route checks (the parsed body or the validation message)
// and `handleJinaFoundationProxy` (`open-sse/handlers/jinaFoundation.ts`) run
// against scripted Jina answers: each case records the request the handler
// sent and the status, content type and body it answered. Nothing leaves the
// process.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";

const NAMED = {
  "xxhash-wasm": ["h64"],
  ws: ["WebSocket", "WebSocketServer"],
  undici: ["Agent", "buildConnector", "ProxyAgent"],
  socks: ["SocksClient"],
  yazl: ["ZipFile"],
  jose: ["SignJWT", "importPKCS8"],
  "next/server": ["NextResponse", "NextRequest"],
};
const inert = (specifier) =>
  `data:text/javascript,const inert = new Proxy(function () {}, { get: (_, key) => (key === "then" ? undefined : inert), apply: () => inert, construct: () => inert }); export default inert; ${(NAMED[specifier] ?? []).map((name) => `export const ${name} = inert;`).join(" ")}`;
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "@/lib/usageDb" || specifier.endsWith("/lib/usageDb.ts")) {
      return { url: "data:text/javascript,export const saveCallLog = async () => {};", shortCircuit: true };
    }
    try {
      return next(specifier, context);
    } catch (error) {
      const bare = !specifier.startsWith(".") && !specifier.startsWith("/") && !specifier.includes(":");
      if (bare && error?.code === "ERR_MODULE_NOT_FOUND") return { url: inert(specifier), shortCircuit: true };
      throw error;
    }
  },
});

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const schemas = await import(`${root}src/shared/validation/schemas/apiV1.ts`);
const { validateBody, isValidationFailure } = await import(`${root}src/shared/validation/helpers.ts`);
const { handleJinaFoundationProxy } = await import(`${root}open-sse/handlers/jinaFoundation.ts`);

const validate = (schema, raw) => {
  const result = validateBody(schema, raw);
  return isValidationFailure(result) ? { error: result.error.message } : { result: result.data };
};

const classifyBodies = [
  { input: "text" },
  { input: "  padded  " },
  { input: "   " },
  { input: "" },
  { input: ["a", { image: "x" }] },
  { input: [] },
  { input: 3 },
  {},
  { model: " jina-embeddings-v3 ", input: "a", labels: [" x ", "y"] },
  { model: "", input: "a" },
  { model: 5, input: "a" },
  { input: "a", labels: [] },
  { input: "a", labels: ["x", " "] },
  { input: "a", labels: "x" },
  { input: "a", classifier_id: " c-1 " },
  { input: "a", classifier_id: "  " },
  { input: "a", extra: { kept: true }, labels: ["l"] },
  [],
  null,
];
const segmentBodies = [
  { content: "Hello world" },
  { content: "  padded  " },
  { content: "  " },
  { content: 4 },
  {},
  { content: "a", tokenizer: " cl100k_base ", return_tokens: true, return_chunks: false },
  { content: "a", tokenizer: " " },
  { content: "a", return_tokens: "yes" },
  { content: "a", max_chunk_length: "1000" },
  { content: "a", max_chunk_length: 0 },
  { content: "a", max_chunk_length: -1 },
  { content: "a", max_chunk_length: "abc" },
  { content: "a", max_chunk_length: 12.5, head: 2 },
  { content: "a", max_chunk_length: null },
];

let script = [];
let seen = [];
globalThis.fetch = async (url, init = {}) => {
  seen.push({ method: init.method ?? "GET", url: String(url), headers: init.headers ?? {}, body: init.body ?? null });
  const next = script.shift();
  if (!next || next.throw) throw new TypeError("fetch failed");
  return new Response(next.body, { status: next.status });
};

const answers = [
  { status: 200, body: '{"data":[{"prediction":"x","score":0.9}],"usage":{"total_tokens":3}}' },
  { status: 200, body: "" },
  { status: 200, body: "not json" },
  { status: 200, body: "[1,2]" },
  { status: 400, body: '{"message":"bad input"}' },
  { status: 400, body: '{"message":"","error":{"message":"nested"}}' },
  { status: 422, body: '{"error":"flat error"}' },
  { status: 422, body: '{"error":{"message":"nested only"}}' },
  { status: 401, body: '{"detail":"Unauthorized"}' },
  { status: 429, body: "slow down" },
  { status: 500, body: "" },
  { status: 503, body: "x".repeat(600) },
  { throw: true },
];
const proxyCases = [];
for (const answer of answers) {
  for (const route of [
    { path: "/v1/classify", upstreamUrl: "https://api.jina.ai/v1/classify", model: "jina-embeddings-v3" },
    { path: "/v1/segment", upstreamUrl: "https://segment.jina.ai/", model: "segment" },
  ]) {
    script = [answer];
    seen = [];
    const response = await handleJinaFoundationProxy({
      ...route,
      body: { input: "a", labels: ["x"] },
      credentials: { apiKey: "jina-secret", connectionId: "c-1" },
      provider: "jina-ai",
    });
    const text = await response.text();
    proxyCases.push({
      answer,
      route: route.path,
      sent: seen,
      status: response.status,
      contentType: response.headers.get("content-type"),
      cors: ["access-control-allow-methods", "access-control-allow-headers", "access-control-expose-headers"].map((name) => response.headers.get(name)),
      body: text ? JSON.parse(text) : null,
    });
  }
}
// No token: the handler's own 401.
const missing = await handleJinaFoundationProxy({
  path: "/v1/classify",
  upstreamUrl: "https://api.jina.ai/v1/classify",
  body: {},
  credentials: { apiKey: "", accessToken: null },
  provider: "jina-ai",
});

writeFileSync(
  out,
  `${JSON.stringify(
    {
      classify: classifyBodies.map((body) => ({ body, ...validate(schemas.v1ClassifySchema, body) })),
      segment: segmentBodies.map((body) => ({ body, ...validate(schemas.v1SegmentSchema, body) })),
      proxy: proxyCases,
      missing: { status: missing.status, body: await missing.json() },
    },
    null,
    1
  )}\n`
);
