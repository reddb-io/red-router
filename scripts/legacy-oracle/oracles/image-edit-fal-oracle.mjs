// Legacy fal image edits (`handleFalAIImageEdit`, the `fal-ai` branch of the
// `/v1/images/edits` route), run end to end against scripted provider
// answers: each case records the requests the handler sent (method, URL,
// headers, body) and the result it returned. A failed call is not scripted:
// the legacy proxy fetch retries it, the native client does not. Nothing
// leaves the process.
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
  const payload = next.base64 !== undefined ? Buffer.from(next.base64, "base64") : next.text;
  return new Response(payload, { status: next.status, headers: { "content-type": next.type } });
};

globalThis.__oracleFetch = mockFetch;
globalThis.fetch = mockFetch;
const remote = await import(`${root}src/shared/network/remoteImageFetch.ts`);
remote.setPinnedFetchTestOverride(mockFetch);
const { handleFalAIImageEdit, isFalImageEditModel } = await import(`${root}open-sse/handlers/imageGeneration/providers/fal.ts`);

const answer = (body, status = 200) => ({ status, type: "application/json", text: typeof body === "string" ? body : JSON.stringify(body) });
const image = (base64, type = "image/png") => ({ status: 200, type, base64 });
const PNG = { bytes: Buffer.from("png-bytes"), mime: "image/png" };
const JPEG = { bytes: Buffer.from("jpeg-bytes"), mime: "" };

const cases = [
  ["fal-ai/flux-2-pro", { prompt: "make it blue" }, [PNG], [answer({ images: [{ url: "https://93.184.216.34/out.png", content_type: "image/png" }], seed: 3 }), image("T1VU")]],
  ["fal-ai/flux-2-flex", { prompt: "p", size: "1024x1024", response_format: "jpeg" }, [PNG, JPEG], [answer({ data: [{ b64_json: "QUJD" }], created: 17 })]],
  ["fal-ai/flux-2-max", { prompt: "p", size: "800x600", response_format: "webp" }, [PNG], [answer({ image: "QUJD", url: "https://93.184.216.34/x.png" }), image("WFg=", "image/png")]],
  ["fal-ai/flux-2-pro", { prompt: "p", size: "abcx5x9", response_format: "b64_json" }, [PNG], [answer({ images: ["data:image/png;base64,QUJD", "https://93.184.216.34/s.png", "raw64", 5, null, { image_url: "data:image/jpeg;base64,SlBH" }, { file_url: "plain" }, {}] }), image("U1RS", "image/png")]],
  ["fal-ai/flux-2-pro", { prompt: "p", size: "big", response_format: "url" }, [PNG], [answer({ result: { sample: "https://93.184.216.34/r.png", images: [{ base64: "QkFT" }] }, sample: "data:image/webp;base64,V0VC", created: "x" }), image("UlI=")]],
  ["fal-ai/flux-2-pro", { prompt: "p", size: " 1.5x2" }, [PNG], [answer({})]],
  ["fal-ai/flux-2-pro", { prompt: "p" }, [PNG], [answer({ images: [{ url: "  " }] })]],
  ["fal-ai/flux-2-pro", { prompt: "p" }, [PNG], [answer({ images: [{ url: "https://93.184.216.34/gone.png" }] }), answer("gone", 404)]],
  ["fal-ai/flux-2-pro", { prompt: "p" }, [PNG], [answer({ detail: [{ msg: "bad image" }] }, 422)]],
  ["fal-ai/flux-2-pro", { prompt: "p" }, [PNG], [answer("", 500)]],
];

const handlers = [];
for (const [model, fields, images, answers] of cases) {
  script = answers.map((entry) => ({ ...entry }));
  seen = [];
  const body = { prompt: fields.prompt, size: fields.size ?? undefined, response_format: fields.response_format ?? undefined, n: 1 };
  const result = await handleFalAIImageEdit({ model, provider: "fal-ai", providerConfig: { baseUrl: "https://fal.run" }, body, images, credentials: { apiKey: "secret" }, log: null });
  if (result.success && typeof result.data.created === "number" && result.data.created > 1e9) result.data.created = "now";
  handlers.push({ model, fields, images: images.map(({ bytes, mime }) => ({ base64: bytes.toString("base64"), mime })), responses: answers, requests: seen, result });
}

const models = ["fal-ai/flux-2-pro", "fal-ai/flux-2-flex", "fal-ai/flux-2-max", "flux-2-pro", "fal-ai/flux-2-pro/edit", null].map((model) => ({ model, edit: isFalImageEditModel(model) }));

writeFileSync(out, `${JSON.stringify({ handlers, models }, null, 1)}\n`);
