// Legacy image edits on a custom OpenAI-compatible node (`handleOpenAIImageEdit`,
// the last branch of the `/v1/images/edits` route), run end to end against
// scripted provider answers: each case records the connection's base URL, the
// request the handler sent (URL, headers, the multipart body as base64 with
// its random boundary replaced by `BOUNDARY`) and the result it returned.
// Nothing leaves the process.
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
  `data:text/javascript,const inert = new Proxy(function () {}, { get: (_, key) => (key === "then" ? undefined : inert), apply: () => inert, construct: () => inert }); export default inert; ${(NAMED[specifier] ?? []).map((name) => `export const ${name} = inert;`).join(" ")}${specifier === "undici" ? " export const fetch = (...args) => globalThis.__oracleFetch(...args);" : ""}`;
registerHooks({
  resolve(specifier, context, next) {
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

let script = [];
let seen = [];
const mockFetch = async (url, init = {}) => {
  const headers = {};
  for (const [name, value] of Object.entries(init.headers ?? {})) headers[name.toLowerCase()] = value;
  seen.push({ method: init.method ?? "GET", url: String(url), headers, body: init.body ?? null });
  const next = script.shift();
  if (!next || next.throw) throw new TypeError("fetch failed");
  return new Response(next.text, { status: next.status, headers: { "content-type": "application/json" } });
};

globalThis.__oracleFetch = mockFetch;
globalThis.fetch = mockFetch;
const { handleOpenAIImageEdit } = await import(`${root}open-sse/handlers/imageGeneration.ts`);
globalThis.fetch = mockFetch;

const answer = (body, status = 200) => ({ status, text: typeof body === "string" ? body : JSON.stringify(body) });
const NODE = "https://node.example/v1";
const PNG = Buffer.from("png-bytes\r\n--not-a-boundary");
const IMAGE = [{ b64_json: "T1VU" }];

// [the connection's base URL, the edit fields, the scripted answer]
const cases = [
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, answer({ created: 12, data: IMAGE })],
  [`${NODE}/`, { model: "edit-model", prompt: "make it \"blue\"", imageMime: "image/jpeg", size: "1024x1024", responseFormat: "b64_json" }, answer({ data: [{ url: "https://cdn.example/out.png" }, { b64_json: "" }] })],
  [`${NODE}/images/generations`, { model: "vendor/edit", prompt: "make it blue", imageMime: null, size: null, responseFormat: null }, answer({ created: 0, data: IMAGE })],
  [`${NODE}/images/edits/`, { model: "edit-model", prompt: "make it blue", imageMime: "" }, answer({ created: "soon", data: IMAGE })],
  [` ${NODE}// `, { model: "edit-model", prompt: "make it blue", imageMime: "image/webp" }, answer({ data: [] })],
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, answer({ data: { b64_json: "T1VU" } })],
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, answer({ data: [{ url: "" }, { b64_json: 5 }, "text", null] })],
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, answer([IMAGE])],
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, answer("null")],
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, answer("{\"error\":{\"message\":\"bad image\"}}", 400)],
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, answer("", 503)],
  [NODE, { model: "edit-model", prompt: "make it blue", imageMime: "image/png" }, { throw: true }],
];

const results = [];
for (const [baseUrl, fields, response] of cases) {
  script = [{ ...response }];
  seen = [];
  const result = await handleOpenAIImageEdit({
    provider: "media-node",
    credentials: { apiKey: "secret", providerSpecificData: { baseUrl } },
    imageBytes: PNG,
    n: 1,
    log: null,
    ...fields,
  });
  if (result?.data && typeof result.data.created === "number" && result.data.created > 1000) {
    result.data.created = "now";
  }
  const [request] = seen;
  const boundary = /boundary=(.+)$/.exec(request.headers["content-type"])[1];
  const body = Buffer.from(request.body).toString("latin1").split(boundary).join("BOUNDARY");
  results.push({
    baseUrl,
    fields,
    image: PNG.toString("base64"),
    response: response.throw ? { throw: true } : { status: response.status, body: response.text },
    request: {
      method: request.method,
      url: request.url,
      authorization: request.headers.authorization,
      contentType: request.headers["content-type"].split(boundary).join("BOUNDARY"),
      body: Buffer.from(body, "latin1").toString("base64"),
    },
    result,
  });
}

writeFileSync(out, `${JSON.stringify({ cases: results }, null, 2)}\n`);
