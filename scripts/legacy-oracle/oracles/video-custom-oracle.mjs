// Legacy video generation for custom models (`handleVideoGeneration` with a
// `resolvedProvider`): the `generationConfig.preset` job presets (Agnes,
// muapi, Sora) through `handleVideoJobGeneration`, the unknown-preset answer
// and the OpenAI-compatible fallback at the node's base URL, run end to end
// against scripted provider answers. Each case records the custom model's
// preset, the connection's base URL, the requests the handler sent (method,
// URL, headers, body) and the result it returned. The custom model rows come
// from a scripted `getAllCustomModels`; timers are shortened and nothing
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
};
const inert = (specifier) =>
  `data:text/javascript,const inert = new Proxy(function () {}, { get: (_, key) => (key === "then" ? undefined : inert), apply: () => inert, construct: () => inert }); export default inert; ${(NAMED[specifier] ?? []).map((name) => `export const ${name} = inert;`).join(" ")}${specifier === "undici" ? " export const fetch = (...args) => globalThis.__oracleFetch(...args);" : ""}`;
// The custom model rows the video handler reads.
const CUSTOM_MODELS = "data:text/javascript,export const getAllCustomModels = async () => globalThis.__oracleCustomModels;";
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "@/lib/db/models" && context.parentURL?.endsWith("/handlers/videoGeneration.ts")) {
      return { url: CUSTOM_MODELS, shortCircuit: true };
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

const realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (fn, _ms, ...args) => realSetTimeout(fn, 0, ...args);

let script = [];
let seen = [];
const mockFetch = async (url, init = {}) => {
  const headers = {};
  for (const [name, value] of Object.entries(init.headers ?? {})) headers[name.toLowerCase()] = value;
  seen.push({ method: init.method ?? "GET", url: String(url), headers, body: init.body ?? null });
  const next = script.shift();
  if (!next || next.throw) throw new TypeError("fetch failed");
  return new Response(next.text, {
    status: next.status ?? 200,
    headers: { "content-type": next.type ?? "application/json" },
  });
};

globalThis.__oracleFetch = mockFetch;
const PROVIDER = "media-node";
// One custom model per preset; `plain` has none and `numeric` a preset the
// handler does not read as one.
const PRESETS = {
  "mu/veo3": "muapi-video-job",
  "sora-2": "sora-job",
  "agnes-custom": "agnes-video-job",
  "agnes-25": "agnes-video-2.5-job",
  noop: "openai-video",
  odd: "nope",
  empty: "",
  numeric: 5,
};
globalThis.__oracleCustomModels = {
  [PROVIDER]: [
    ...Object.entries(PRESETS).map(([id, preset]) => ({ id, generationConfig: { preset } })),
    { id: "plain" },
    { id: "configured", generationConfig: {} },
  ],
};
const { handleVideoGeneration } = await import(`${root}open-sse/handlers/videoGeneration.ts`);
globalThis.fetch = mockFetch;

const ok = (body) => ({ body });
const status = (code, body) => ({ status: code, body });
const MUAPI = "https://muapi.example";
const NODE = "https://node.example/v1";

// [model, the request fields, the scripted answers, the connection's base URL]
const cases = [
  // muapi: the raw key header, the model in the path, no model in the body.
  ["mu/veo3", { aspect_ratio: "16:9", duration: 5, prompt: "a fox" }, [ok({ request_id: "r1" }), ok({ status: "processing" }), ok({ status: "completed", outputs: ["https://cdn.example/m.mp4"] })], `${MUAPI}/`],
  ["mu/veo3", { duration: "5", image_url: "https://cdn.example/i.png" }, [ok({ id: "x2" }), ok({ status: "failed" })], null],
  ["mu/veo3", { max_polls: 2, poll_interval_ms: 1, prompt: "a fox" }, [ok({ request_id: "r3" }), ok({ status: "queued" }), ok({ status: "queued" })], ` ${MUAPI}// `],
  ["mu/veo3", { prompt: "a fox" }, [status(402, "{\"error\":\"no credits\"}")], MUAPI],
  ["mu/veo3", { prompt: "a fox" }, [ok({})], MUAPI],
  ["mu/veo3", { prompt: "a fox" }, [ok({ request_id: "r6" }), ok({ status: "completed", outputs: [] })], MUAPI],
  ["mu/veo3", { prompt: "a fox" }, [{ throw: true }], MUAPI],
  // Sora: a numeric duration is the string `seconds`, which the body's own wins over.
  ["sora-2", { duration: 8, prompt: "a fox", size: "1280x720" }, [ok({ id: "vid_1" }), ok({ status: "in_progress" }), ok({ status: "completed", data: [{ url: "https://cdn.example/s.mp4" }] })], "https://sora.example"],
  ["sora-2", { aspect: "wide", duration: 2.5, prompt: "a fox", seconds: 4, size: "720x1280" }, [ok({ id: "vid_2" }), ok({ status: "completed", data: "https://cdn.example/t.mp4" })], null],
  ["sora-2", { duration: "8", prompt: "a fox" }, [ok({ id: "vid_3" }), status(500, "oops")], "https://sora.example/v1/"],
  // The Agnes presets on a custom node.
  ["agnes-custom", { image: "https://cdn.example/i.png", prompt: "a fox" }, [ok({ video_id: "v 1" }), ok({ status: "completed", metadata: { url: "https://cdn.example/a.mp4" } })], "https://agnes.example"],
  ["agnes-25", { prompt: "a fox", seconds: 8 }, [ok({ id: "a2" }), ok({ status: "completed", metadata: { url: "https://cdn.example/b.mp4" } })], null],
  // A preset the registry does not know, before any request.
  ["noop", { prompt: "a fox" }, [], NODE],
  ["odd", { prompt: "a fox" }, [], NODE],
  ["empty", { prompt: "a fox" }, [], NODE],
  // No preset: the OpenAI-compatible endpoint beside the node's base URL.
  ["plain", { prompt: "a fox" }, [ok({ created: 9, data: [{ url: "https://cdn.example/n.mp4" }] })], NODE],
  ["plain", { duration: 5, prompt: "a fox", size: "720p" }, [ok({ data: [{ b64_json: "QQ==" }] })], `${NODE}/`],
  ["plain", { prompt: "a fox" }, [ok({ data: [] })], `${NODE}/videos/generations/`],
  ["plain", { prompt: "a fox" }, [status(404, "<html>missing</html>")], ` ${NODE} `],
  ["plain", { prompt: "a fox" }, [{ throw: true }], NODE],
  ["numeric", { prompt: "a fox" }, [ok({ data: [{ url: "https://cdn.example/u.mp4" }] })], NODE],
  ["configured", { prompt: "a fox" }, [ok({ data: [{ url: "https://cdn.example/c.mp4" }] })], NODE],
  ["unlisted", { prompt: "a fox" }, [ok({ data: [{ url: "https://cdn.example/l.mp4" }] })], NODE],
];

const results = [];
for (const [model, fields, responses, baseUrl] of cases) {
  const answers = responses.map((response) =>
    response.throw
      ? { throw: true }
      : {
          status: response.status ?? 200,
          text: typeof response.body === "string" ? response.body : JSON.stringify(response.body),
        },
  );
  script = answers.map((answer) => ({ ...answer }));
  seen = [];
  const body = { model: `${PROVIDER}/${model}`, ...fields };
  const credentials = { apiKey: "secret", ...(baseUrl === null ? {} : { providerSpecificData: { baseUrl } }) };
  const result = await handleVideoGeneration({ body, credentials, log: null, resolvedProvider: PROVIDER });
  if (result?.data && typeof result.data.created === "number" && result.data.created > 1000) {
    result.data.created = "now";
  }
  const preset = PRESETS[model];
  const recorded = answers.map((answer) => (answer.throw ? { throw: true } : { status: answer.status, body: answer.text }));
  results.push({
    model,
    // The preset the handler reads from the row: a string, or none.
    preset: typeof preset === "string" ? preset : null,
    body: fields,
    baseUrl,
    responses: recorded,
    requests: seen,
    result,
  });
}

writeFileSync(out, `${JSON.stringify({ cases: results }, null, 2)}\n`);
