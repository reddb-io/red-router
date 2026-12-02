// Legacy video handlers of the media-only providers (`handleVideoGeneration`
// branches `kie-video`, `haiper-video`, `leonardo-video`, `segmind` and
// `fal-ai-video`), run end to end against scripted provider answers: each
// case records the requests the handler sent (method, URL, headers, body)
// and the result it returned. Timers are shortened; nothing leaves the
// process.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";

// Packages the executor registry imports that the handlers never call here
// (missing from legacy-deps) resolve to an inert module.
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

// proxyFetch patches the global fetch on import; both paths reach the script.
globalThis.__oracleFetch = mockFetch;
const { handleVideoGeneration } = await import(`${root}open-sse/handlers/videoGeneration.ts`);
globalThis.fetch = mockFetch;

const ok = (body) => ({ body });
const status = (code, body) => ({ status: code, body });
const media = (text) => ({ body: text, type: "video/mp4" });

const cases = [
  // Kie
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ code: 200, data: { taskId: "t1" } }), ok({ data: { state: "waiting" } }), ok({ data: { state: "success", resultJson: JSON.stringify({ resultUrls: ["https://cdn.example/a.mp4", "", 5] }) } })]],
  ["kie/veo/veo-3-1", { prompt: "a fox", duration: 8, aspect_ratio: "9:16", sound: true }, [ok({ taskId: 42 }), ok({ data: { successFlag: 1, response: { resultUrls: ["https://cdn.example/b.mp4"] } } })]],
  ["kie/kling-3.0/video", { prompt: "a fox", duration: "10", aspect_ratio: 5, sound: "yes" }, [ok({ data: { taskId: "t3" } }), ok({ data: { status: "GENERATE_FAILED", failMsg: "moderated" } })]],
  ["kie/veo/veo-3-1", { prompt: "a fox", duration: 0 }, [ok({ msg: "no credits" })]],
  ["kie/veo/veo-3-1", { prompt: "a fox", duration: 2.5 }, [ok({})]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ data: { taskId: "" }, message: "m" })]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [status(401, "unauthorized")]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [status(500, "")]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ data: { taskId: "t4" } }), status(500, "boom")]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ data: { taskId: "t5" } }), ok({ data: { state: "fail", errorMessage: "bad" } })]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ data: { taskId: "t6" } }), ok({ msg: "FAIL", data: {} })]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ data: { taskId: "t7" } }), ok({ data: { state: "error" } })]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ data: { taskId: "t8" } }), ok({ data: { state: "COMPLETED", resultJson: { videoUrls: ["https://cdn.example/c.mp4"] } } })]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [ok({ data: { taskId: "t9" } }), ok({ data: { status: "SUCCESS", resultJson: "not json" } })]],
  ["kie/veo/veo-3-1", { prompt: "a fox" }, [{ throw: true }]],
  // Haiper
  ["haiper/gen2", { prompt: "a fox", duration: 9 }, [ok({ job_id: "j1" }), ok({ status: "processing" }), ok({ status: "completed", creation_url: "https://cdn.example/h.mp4" }), media("MP4")]],
  ["haiper/gen2", { prompt: "a fox" }, [status(400, "bad prompt")]],
  ["haiper/gen2", { prompt: "a fox" }, [ok({ job_id: "j2" }), ok({ status: "failed" })]],
  ["haiper/gen2", { prompt: "a fox" }, [ok({ job_id: 7 }), ok({ status: "succeeded", output: { video_url: "https://cdn.example/h2.mp4" } }), media("X")]],
  ["haiper/gen2", { prompt: "a fox" }, [ok({ job_id: "j3" }), ok({ status: "completed" }), ok({ status: "failed" })]],
  // Leonardo
  ["leonardo/phoenix", { prompt: "a fox" }, [ok({ sdGenerationJob: { generationId: "g1" } }), ok({ generations_by_pk: { status: "PENDING" } }), ok({ generations_by_pk: { status: "COMPLETE", generated_images: [{ url: "https://cdn.example/l.mp4" }] } }), media("LEO")]],
  ["leonardo/phoenix", { prompt: "a fox" }, [ok({})]],
  ["leonardo/phoenix", { prompt: "a fox" }, [status(402, "no credits")]],
  ["leonardo/phoenix", { prompt: "a fox" }, [ok({ sdGenerationJob: { generationId: "g2" } }), ok({ status: "FAILED" })]],
  ["leonardo/phoenix", { prompt: "a fox" }, [ok({ sdGenerationJob: { generationId: "g3" } }), ok({ status: "COMPLETE", generated_images: [] }), ok({ status: "FAILED" })]],
  // Segmind
  ["segmind/kling-2.1", { prompt: "a fox" }, [media("VID")]],
  ["segmind/kling-2.1", { prompt: "a fox", negative_prompt: "blur", seed: 4, duration: "5", aspect_ratio: "16:9" }, [media("VID")]],
  ["segmind/kling-2.1", { prompt: "a fox", negative_prompt: 3, seed: "4", duration: null, aspect_ratio: 1 }, [media("VID")]],
  ["segmind/kling-2.1", { prompt: "a fox", duration: "abc", seed: 2.5 }, [media("VID")]],
  ["segmind/kling-2.1", { prompt: "a fox" }, [status(400, '{"error":"bad"}')]],
  ["segmind/kling-2.1", { prompt: "a fox" }, [status(500, "")]],
  ["segmind/kling-2.1", { prompt: "a fox" }, [{ throw: true }]],
  // fal
  ["fal-ai/veo3.1/lite", { prompt: "a fox" }, [ok({ request_id: "r1" }), ok({ status: "IN_QUEUE" }), ok({ status: "COMPLETED" }), ok({ video: { url: "https://cdn.example/f.mp4", content_type: "video/mp4" } })]],
  ["fal-ai/veo3.1/lite", { prompt: " a fox ", duration: 6, quality: "hd", generate_audio: false, negative_prompt: " no ", seed: 3, auto_fix: true, safety_tolerance: "2", aspect_ratio: "9:16" }, [ok({ request_id: "r2", status_url: "https://queue.example/s", response_url: "/rel/r" }), ok({ status: "COMPLETED" }), ok({ created: 17, video: { url: "https://cdn.example/f.webm?x=1" } })]],
  ["fal-ai/veo3.1/lite", { prompt: "a fox", duration: "4s", resolution: "1080p", seed: "3", auto_fix: "yes", negative_prompt: "  " }, [ok({ video: { url: "https://cdn.example/x.y/clip" } })]],
  ["fal-ai/veo3.1/lite", { prompt: "a fox", duration: 5 }, [ok({ video: { url: "https://cdn.example/a.b.MOV" } })]],
  ["fal-ai/xai/grok-imagine-video/text-to-video", { prompt: "a fox", image_urls: ["https://cdn.example/i.png"], duration: "10s", resolution: "480p" }, [ok({ video: { url: "u", file_name: "clip.MOV" } })]],
  ["fal-ai/xai/grok-imagine-video/text-to-video", { prompt: "a fox", image_urls: ["https://cdn.example/i.png", " ", "https://cdn.example/j.png"], duration: 7.6 }, [status(422, { detail: [{ msg: "bad" }], a: 1 })]],
  ["fal-ai/xai/grok-imagine-video/text-to-video", { prompt: "a fox", duration: "x" }, [ok({ video: { url: "v", content_type: "a/b/c" } })]],
  ["fal-ai/google/gemini-omni-flash", { prompt: "a fox", image_url: "https://cdn.example/i.png", duration: 12.6, aspect_ratio: "1:1" }, [ok({ request_id: "r5" }), ok({ status: "FAILED" })]],
  ["fal-ai/google/gemini-omni-flash", { prompt: "a fox", duration: "2.5s" }, [ok({})]],
  ["fal-ai/google/gemini-omni-flash", { prompt: "a fox", image_urls: ["https://cdn.example/k.png"], duration: 1 }, [ok({ request_id: "r6" }), status(500, { error: "x" })]],
  ["fal-ai/veo3.1/lite", { prompt: "a fox" }, [ok({ request_id: "r7" }), ok({ status: "COMPLETED" }), status(404, "gone")]],
  ["fal-ai/veo3.1/lite", { prompt: "a fox" }, [ok({ request_id: "r8" }), ok({}), ok({ status: "COMPLETED" }), ok({ video: { url: "" } })]],
  ["fal-ai/veo3.1/lite", { prompt: "a fox" }, [{ throw: true }]],
];

const results = [];
for (const [model, fields, responses] of cases) {
  // Each scripted answer as the status and exact text the handler reads.
  const answers = responses.map((response) =>
    response.throw
      ? { throw: true }
      : {
          status: response.status ?? 200,
          text: typeof response.body === "string" ? response.body : JSON.stringify(response.body),
          type: response.type,
        },
  );
  script = answers.map((answer) => ({ ...answer }));
  seen = [];
  const body = { model, ...fields };
  const result = await handleVideoGeneration({ body, credentials: { apiKey: "secret" }, log: null });
  if (result?.data && typeof result.data.created === "number" && result.data.created > 1000) {
    result.data.created = "now";
  }
  const recorded = answers.map((answer) => (answer.throw ? { throw: true } : { status: answer.status, body: answer.text }));
  results.push({ model, body: fields, responses: recorded, requests: seen, result });
}

writeFileSync(out, `${JSON.stringify(results, null, 2)}\n`);
