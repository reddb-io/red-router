// Legacy video handlers of the media-only providers (`handleVideoGeneration`
// branches `kie-video`, `haiper-video`, `leonardo-video`, `segmind` and
// `fal-ai-video`) and of the chat providers that also serve video
// (`deepinfra-video`, `dashscope-video`), run end to end against scripted
// provider answers: each case records the API base it used, the requests the
// handler sent (method, URL, headers, body) and the result it returned, and
// `dashscopeBases` the DashScope media base `resolveAlibabaProviderMediaBaseUrl`
// derives from a connection's endpoint. Timers are shortened; nothing leaves
// the process.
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

// ComfyUI's workflow seed is random; pin it to 0.
Math.random = () => 0;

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
const { VIDEO_PROVIDERS } = await import(`${root}open-sse/config/videoRegistry.ts`);
const regions = await import(`${root}src/shared/constants/alibabaProviderRegions.ts`);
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
  // DeepInfra
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [ok({ video_url: "https://cdn.example/d.mp4", seed: 1 })]],
  ["deepinfra/Wan-AI/Wan2.2-TI2V-5B", { prompt: "a fox", negative_prompt: "blur", image: "https://cdn.example/i.png", seed: 3 }, [ok({ video_url: "https://cdn.example/d.mp4" })]],
  ["deepinfra/Wan-AI/Wan2.2-TI2V-5B", { prompt: "a fox", negative_prompt: "", image: null, image_url: "https://cdn.example/j.png", seed: 2.5 }, [ok({ video_url: "https://cdn.example/d.mp4" })]],
  ["deepinfra/Wan-AI/Wan2.2-TI2V-5B", { prompt: "a fox", image: 5, image_url: "x", seed: "4" }, [ok({ video_url: "" })]],
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [status(400, { detail: "bad prompt" })]],
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [status(500, { error: { message: "boom" } })]],
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [status(503, "not json")]],
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [ok({ inference_status: { status: "failed", error: "nsfw" } })]],
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [ok({ error: "", detail: "d", message: "m" })]],
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [ok({ message: { message: "nested" } })]],
  ["deepinfra/Wan-AI/Wan2.2-T2V-A14B", { prompt: "a fox" }, [{ throw: true }]],
  // nanogpt: the OpenAI-format video endpoint with the chat key.
  ["nanogpt/veo-3", { prompt: "a fox" }, [ok({ created: 9, data: [{ url: "https://cdn.example/n.mp4" }] })]],
  ["nanogpt/veo-3", { prompt: "a fox", duration: 5 }, [ok({ data: [{ b64_json: "QQ==" }], created: 0 })]],
  ["nanogpt/kling", { prompt: "a fox", duration: "5" }, [ok({})]],
  ["nanogpt/kling", { prompt: "a fox", duration: 2.5 }, [ok({ data: null, created: "" })]],
  ["nanogpt/kling", { prompt: "a fox" }, [ok([1])]],
  ["nanogpt/kling", { prompt: "a fox" }, [ok("null")]],
  ["nanogpt/kling", { prompt: "a fox" }, [ok("")]],
  ["nanogpt/kling", { prompt: "a fox" }, [ok("oops")]],
  ["nanogpt/kling", { prompt: "a fox" }, [status(404, "<html>missing</html>")]],
  ["nanogpt/kling", { prompt: "a fox" }, [{ throw: true }]],
  // DashScope (alibaba, qwen-cloud and the coding plans)
  ["alibaba/happyhorse-1.1-t2v", { prompt: "a fox", size: "1920x1080", duration: 5, seed: 3, watermark: false, prompt_extend: true, shot_type: " multi ", negative_prompt: " ugly " }, [ok({ output: { task_id: "d1" } }), ok({ output: { task_status: "RUNNING" } }), ok({ output: { task_status: "SUCCEEDED", video_url: "https://cdn.example/a.mp4" } })]],
  ["alibaba/happyhorse-1.1-i2v", { image_url: "https://cdn.example/i.png" }, [ok({ output: { task_id: "d2" } }), ok({ output: { task_status: "FAILED", message: "moderated" } })]],
  ["alibaba/happyhorse-1.1-i2v", { prompt: "a fox" }, []],
  ["alibaba/happyhorse-1.1-r2v", { prompt: "a fox", image: ["https://cdn.example/a.png", "https://cdn.example/b.png"], reference_images: "https://cdn.example/c.png", resolution: "1080p", ratio: "4:3", parameters: { fps: 24, resolution: "x" } }, [ok({ message: "quota" })]],
  ["alibaba/wan2.7-videoedit", { prompt: "a fox", video_url: "https://cdn.example/v.mp4", image: "https://cdn.example/i.png", media: [] }, [ok({ errors: [{ message: "e" }] })]],
  ["alibaba/wan2.7-videoedit", { prompt: "a fox" }, []],
  ["alibaba/wan2.7-t2v-2026-06-12", { prompt: "a fox", audio: "https://cdn.example/a.mp3", aspect_ratio: "16:9", size: "1280*720", duration: "x" }, [status(400, {})]],
  ["alibaba/wan2.7-i2v-2026-04-25", { media: [{ type: "first_frame", image_url: " https://cdn.example/f.png " }, { type: "last_frame", url: "https://cdn.example/l.png", reference_voice: " v " }, { type: "bogus", url: "https://cdn.example/r.png" }, { url: "  " }, "str"], seed: -1, duration: null }, [ok({ output: { task_id: "d8" } }), ok({ output: { task_status: "SUCCEEDED" } })]],
  ["alibaba/wan2.7-r2v-2026-06-12", { prompt: "a fox", image_urls: ["https://cdn.example/a.png", "https://cdn.example/a.png"], video_urls: ["https://cdn.example/v.mp4"], reference_videos: [["https://cdn.example/rv.mp4"]], size: "720x720", seed: 4.5 }, [ok({ output: { task_id: "d9" } }), ok({ output: { task_status: "UNKNOWN_ERROR", errors: [{ message: "x" }] } })]],
  ["alibaba/wan2.6-i2v", { prompt: "a fox" }, []],
  ["alibaba/happyhorse-1.1-t2v", { prompt: "a fox", size: "1024X768" }, [ok({ output: { task_id: "d11" } }), ok({ output: { task_status: "SUCCEEDED", video_url: "https://cdn.example/b.mp4" } })], { region: "china-beijing" }],
  ["alibaba/happyhorse-1.1-t2v", { prompt: "a fox" }, [{ throw: true }]],
  ["alibaba/happyhorse-1.1-t2v", { prompt: "a fox", aspect_ratio: " 21:9 ", size: "640x480" }, [ok({ output: { task_id: 12 } }), ok({ output: { task_status: "PENDING" } }), { throw: true }]],
  ["qwen-cloud/wan2.7-i2v", { image: "https://cdn.example/i.png", prompt: "go", parameters: { watermark: true }, watermark: false, audio_url: "https://cdn.example/a.mp3" }, [ok({ output: { task_id: "q1" } }), ok({ output: { task_status: "SUCCEEDED", video_url: "https://cdn.example/q.mp4" } })]],
  ["bailian-coding-plan/happyhorse-1.1-r2v", { prompt: "a fox", image_url: "https://cdn.example/i.png" }, [ok({ output: { task_id: "b1" } }), ok({ output: { task_status: "SUCCEEDED", video_url: "https://cdn.example/c.mp4" } })]],
  ["bcp/happyhorse-1.1-i2v", { image: "https://cdn.example/i.png", resolution: "720P " }, [ok({ output: { task_id: "b2" } }), ok({ output: { task_status: "SUCCEEDED", video_url: "https://cdn.example/c.mp4" } })]],
  ["qct/happyhorse-1.1-t2v", { prompt: "a fox", resolution: "720P " }, [ok({ output: { task_id: "t1" } }), ok({ output: { task_status: "SUCCEEDED", video_url: "https://cdn.example/t.mp4" } })]],
  ["qct/wan2.7-t2v", { prompt: "a fox" }, []],
  // Agnes job presets (extras listed in sorted order)
  ["agnes/agnes-video-v2.0", { prompt: "a fox", duration: 5, image: "https://cdn.example/i.png", max_polls: 3, mode: "std", poll_interval_ms: 1 }, [ok({ video_id: "v1" }), ok({ status: "processing" }), ok({ status: "completed", metadata: { url: "https://cdn.example/a.mp4" } })]],
  ["agnes/agnes-video-2.5", { prompt: "a fox", seconds: 8, size: "720p" }, [ok({ id: "a2" }), ok({ status: " COMPLETED ", data: [{ url: "https://cdn.example/b.PNG?x=1" }, { url: "https://cdn.example/b.mp4" }] })]],
  ["agnes/agnes-video-2.5-flash", { prompt: "a fox", seconds: "6" }, [ok({ task_id: "t3", id: "x" }), ok({ state: "failed" })]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [status(401, "bad key")]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [ok({ id: "  ", request_id: "r4" }), ok({ status: null, task_status: "done", outputs: ["https://cdn.example/o.mp4"] })]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [ok({})]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [ok({ video_id: "v6" }), status(500, "oops")]],
  ["agnes/agnes-video-v2.0", { max_polls: 2, prompt: "a fox" }, [ok({ video_id: "v7" }), ok({ status: "queued" }), ok({ status: "queued" })]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [ok({ video_id: "v8" }), ok({ status: "done", result: "{\"video_url\":\"https://cdn.example/c.mp4\"}" })]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [ok({ video_id: "v9" }), ok({ status: "success", metadata: { url: "relative/path" } })]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [ok({ video_id: "v10" }), ok({ status: "completed" })]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [ok({ video_id: "v11" }), ok({ status: "Cancelled" })]],
  ["agnes/agnes-video-v2.0", { prompt: "a fox" }, [{ throw: true }]],
  // Local engines (the operator-configured base of the account)
  ["comfyui/animatediff", { prompt: "a fox" }, [ok({ prompt_id: "p1" }), status(500, "busy"), ok({ p1: { outputs: {} } }), ok({ p1: { outputs: { "7": { images: [{ filename: "a.webp", subfolder: "x", type: "temp" }, { filename: "b.webp" }] }, "10": { gifs: [{ filename: "c.gif" }] } } } }), media("A"), media("B"), media("C")]],
  ["comfyui/svd-xt", { prompt: "a fox", size: "640x360", frames: "24", steps: 0, cfg_scale: 5.5, fps: 12, negative_prompt: "blur" }, [ok({ prompt_id: "p2" }), ok({ p2: { outputs: { "7": { audio: [{ filename: "a b.webp", subfolder: "", type: "output" }] } } } }), media("V")]],
  ["comfyui/animatediff", { prompt: "a fox", size: "x720" }, [status(400, "bad workflow")]],
  ["comfyui/animatediff", { prompt: "a fox" }, [ok({ prompt_id: "" })]],
  ["comfyui/animatediff", { prompt: "a fox" }, [ok({ prompt_id: "p5" }), ok({ p5: { outputs: { "7": { images: [{ filename: "a.webp" }] } } } }), status(404, "gone")]],
  ["comfyui/animatediff", { prompt: "a fox" }, [{ throw: true }]],
  ["sdwebui/animatediff-webui", { prompt: "a fox" }, [ok({ video: "VklE" })]],
  ["sdwebui/animatediff-webui", { prompt: "a fox", size: "768x432", negative_prompt: "blur", steps: 30, cfg_scale: 6, frames: 0, fps: "10" }, [ok({ images: ["QQ==", { image: "Qg==" }, {}] })]],
  ["sdwebui/animatediff-webui", { prompt: "a fox" }, [ok({})]],
  ["sdwebui/animatediff-webui", { prompt: "a fox" }, [status(422, "bad")]],
  ["sdwebui/animatediff-webui", { prompt: "a fox" }, [{ throw: true }]],
  ["agnes/agnes-other", { prompt: "a fox", duration: 4, timeout_ms: 9 }, [ok({ video_id: "a b" }), ok({ status: "completed", metadata: { url: ["https://cdn.example/x.gif", { video: "data:video/mp4;base64,AA" }] } })]],
];

// The API base the handler used: the registry's, or for the Alibaba family
// the media base of the connection's region.
const handlerBase = (provider, providerSpecificData) => {
  const config = VIDEO_PROVIDERS[provider];
  if (["alibaba", "qwen-cloud", "bailian-coding-plan", "qwen-cloud-token-plan"].includes(provider)) {
    return regions.resolveAlibabaProviderMediaBaseUrl(provider, providerSpecificData, config.baseUrl).replace(/\/$/, "");
  }
  return config.baseUrl.replace(/\/$/, "");
};
const ALIASES = { bcp: "bailian-coding-plan", qct: "qwen-cloud-token-plan" };

const results = [];
for (const [model, fields, responses, providerSpecificData] of cases) {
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
  const credentials = { apiKey: "secret", ...(providerSpecificData ? { providerSpecificData } : {}) };
  const result = await handleVideoGeneration({ body, credentials, log: null });
  const prefix = model.split("/")[0];
  const base = handlerBase(ALIASES[prefix] ?? prefix, providerSpecificData);
  if (result?.data && typeof result.data.created === "number" && result.data.created > 1000) {
    result.data.created = "now";
  }
  const recorded = answers.map((answer) => (answer.throw ? { throw: true } : { status: answer.status, body: answer.text }));
  results.push({ model, body: fields, base, responses: recorded, requests: seen, result });
}

// Connection endpoints (with the region the legacy store keeps beside them)
// and the media base each resolves to.
const endpoints = [
  ["alibaba", "https://dashscope-intl.aliyuncs.com/compatible-mode/v1/chat/completions", "global-sg"],
  ["alibaba", "https://dashscope.aliyuncs.com/compatible-mode/v1", "china-beijing"],
  ["alibaba", "https://DashScope-intl.aliyuncs.com/Compatible-Mode/V1/Models/", "global-sg"],
  ["qwen-cloud", "https://proxy.example/compatible-mode/v1/", "global-sg"],
  ["qwen-cloud", "https://proxy.example/qwen", "global-sg"],
  ["qwen-cloud-token-plan", "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1/chat/completions", "china-beijing"],
  ["bailian-coding-plan", "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic/v1/messages", "global-sg"],
  ["bailian-coding-plan", "https://token-plan.cn-beijing.maas.aliyuncs.com/apps/anthropic/v1", "china-beijing"],
  ["bailian-coding-plan", "https://coding.dashscope.aliyuncs.com/apps/anthropic/v1", "china-beijing"],
  ["bailian-coding-plan", "https://coding-intl.dashscope.aliyuncs.com/apps/anthropic/v1/messages", "global-sg"],
  ["bailian-coding-plan", "https://proxy.example/apps/anthropic/v1/messages", "global-sg"],
  ["bailian-coding-plan", "https://proxy.example/apps/anthropic", "global-sg"],
];
const dashscopeBases = endpoints.map(([provider, baseUrl, region]) => ({
  provider,
  endpoint: baseUrl,
  base: regions.resolveAlibabaProviderMediaBaseUrl(provider, { baseUrl, region }, VIDEO_PROVIDERS[provider].baseUrl),
}));

writeFileSync(out, `${JSON.stringify({ handlers: results, dashscopeBases }, null, 2)}\n`);
