// Legacy music handlers (`handleMusicGeneration` branches `kie-music`,
// `fal-ai-music`, `minimax-music` and `comfyui`), run end to end against
// scripted provider answers: each case records the API base or endpoint it
// used, the requests the handler sent (method, URL, headers, body) and the
// result it returned. Timers are shortened; nothing leaves the process.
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

// The KIE callback comes from the request or the fallback, never the host.
for (const name of ["KIE_CALLBACK_URL", "OMNIROUTE_KIE_CALLBACK_URL", "OMNIROUTE_PUBLIC_URL", "NEXT_PUBLIC_APP_URL", "APP_URL", "PUBLIC_URL"]) {
  delete process.env[name];
}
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

globalThis.__oracleFetch = mockFetch;
const { handleMusicGeneration } = await import(`${root}open-sse/handlers/musicGeneration.ts`);
const { MUSIC_PROVIDERS } = await import(`${root}open-sse/config/musicRegistry.ts`);
globalThis.fetch = mockFetch;

const ok = (body) => ({ body });
const status = (code, body) => ({ status: code, body });
const media = (text) => ({ body: text, type: "audio/wav" });

const REGIONAL = { baseUrl: "https://api.minimaxi.com/v1/music_generation" };
const PROXY = { baseUrl: "https://proxy.example/music" };

const cases = [
  // Kie: the Suno models through /api/v1/generate, a market model (any id
  // with a slash) through the jobs API.
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ code: 200, data: { taskId: "t1" } }), ok({ data: { status: "PENDING" } }), ok({ data: { status: "SUCCESS", response: { sunoData: [{ audioUrl: "https://cdn.example/a.mp3" }, { audio_url: "https://cdn.example/b.mp3" }, { url: 5 }, "https://cdn.example/c.mp3", 7] } } })]],
  ["kie/suno-v3.5", { prompt: "a song", callBackUrl: "https://hooks.example/kie", timeout_ms: 50, poll_interval_ms: 1 }, [ok({ taskId: 9 }), ok({ data: { status: "FIRST_SUCCESS", response: { audioUrl: "https://cdn.example/d.mp3" } } })]],
  ["kie/suno-v4.0", { prompt: "a song", callBackUrl: "  ", callback_url: "https://hooks.example/b" }, [ok({ data: { taskId: "t3" } }), ok({ data: { status: "SUCCESS", response: { sunoData: [] }, data: [{ audioUrl: "" , audio_url: "https://cdn.example/x.mp3" }] } })]],
  ["kie/suno-v4.0", { prompt: "a song", callBackUrl: null, callbackUrl: "https://hooks.example/c" }, [ok({ data: { taskId: "t4" } }), ok({ data: { status: "SUCCESS", resultJson: JSON.stringify({ result: ["https://cdn.example/r.mp3"] }) } })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "t5" } }), ok({ data: { status: "SUCCESS", resultUrl: "https://cdn.example/s.mp3" } })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "t6" } }), ok({ data: { status: "SUCCESS", resultJson: { audio_url: "https://cdn.example/j.mp3" } } })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "t7" } }), ok({ data: { status: "SUCCESS" } })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "t8" } }), ok({ data: { status: "GENERATE_AUDIO_FAILED", failMsg: "f", errorMessage: "e" } })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "t9" } }), ok({ msg: "error", data: {} })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "t10" } }), ok({ data: { state: "fail" } })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ msg: "no credits" })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "" }, message: "m" })]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({})]],
  ["kie/suno-v4.0", { prompt: "a song" }, [status(401, "unauthorized")]],
  ["kie/suno-v4.0", { prompt: "a song" }, [status(500, "")]],
  ["kie/suno-v4.0", { prompt: "a song" }, [ok({ data: { taskId: "t11" } }), status(503, "busy")]],
  ["kie/suno-v4.0", { prompt: "a song" }, [{ throw: true }]],
  ["kie/mureka/song", { prompt: "a song" }, [ok({ data: { taskId: "m1" } }), ok({ data: { state: "success", resultJson: JSON.stringify({ data: [{ audioUrl: "https://cdn.example/m.mp3" }] }) } })]],
  ["suno-v3.5", { prompt: "bare" }, [ok({ data: { taskId: "b1" } }), ok({ data: { successFlag: 1, response: { data: ["https://cdn.example/bare.mp3"] } } })]],
  // fal: ACE-Step through the queue.
  ["fal-ai/ace-step", { prompt: "a song" }, [ok({ request_id: "r1" }), ok({ status: "IN_PROGRESS" }), ok({ status: "COMPLETED" }), ok({ audio: { url: "https://cdn.example/f.wav", content_type: "audio/wav" } })]],
  ["fal-ai/ace-step", { prompt: " a song ", tags: " rock ", lyrics: " la la ", duration: 300, seed: 3, number_of_steps: 27, granularity_scale: "x", guidance_interval: 0.5, guidance_interval_decay: 0, tag_guidance_scale: 1.5, lyric_guidance_scale: 2, minimum_guidance_scale: 3, guidance_scale: 15, scheduler: "heun", guidance_type: "apg" }, [ok({ request_id: "r2", status_url: "https://queue.example/s", response_url: "/rel/r" }), ok({ status: "COMPLETED" }), ok({ created: 17, audio: { url: "https://cdn.example/f.mp3?x=1" } })]],
  ["fal-ai/ace-step", { prompt: "a song", duration: 2, scheduler: "dpm", guidance_type: "x", lyrics: "  " }, [ok({ audio: { url: "https://cdn.example/x.y/clip" } })]],
  ["fal-ai/ace-step", { prompt: "a song", duration: "30" }, [ok({ audio: { url: "u", file_name: "song.FLAC" } })]],
  ["fal-ai/ace-step", { prompt: "a song" }, [status(422, { detail: [{ msg: "bad" }] })]],
  ["fal-ai/ace-step", { prompt: "a song" }, [ok({ request_id: "r5" }), ok({ status: "FAILED" })]],
  ["fal-ai/ace-step", { prompt: "a song" }, [ok({ request_id: "r6" }), ok({ status: "COMPLETED" }), ok({ audio: { url: "" } })]],
  ["fal-ai/ace-step", { prompt: "a song" }, [ok({ request_id: "r7" }), status(500, { error: "x" })]],
  ["fal-ai/ace-step", { prompt: "a song" }, [{ throw: true }]],
  ["ace-step", { prompt: "a song" }, [ok({ audio: { url: "https://cdn.example/bare.wav" } })]],
  // MiniMax: one POST answering the audio (a URL or hex).
  ["minimax/music-2.6", { prompt: "a song" }, [ok({ data: { status: 2, audio: "https://cdn.example/m.mp3" }, base_resp: { status_code: 0 } })]],
  ["minimax/music-3.0", { prompt: " a song ", lyrics: " [verse] ", audio_url: "", output_format: "HEX", audio_setting: { sample_rate: 44100, bitrate: "x", format: "WAV" }, lyrics_optimizer: true, instrumental: false, aigc_watermark: true }, [ok({ data: { status: 2, audio: "48656c6c6f" } })]],
  ["minimax/music-3.0", { prompt: "a song", output_format: "hex", is_instrumental: true, instrumental: false, aigc_watermark: false, audio_setting: { format: "flac", bitrate: 128000 } }, [ok({ data: { status: 2, audio: "abc" } })], REGIONAL],
  ["minimax/music-cover", { prompt: "a song", audio_base64: "QQ==", cover_feature_id: " f1 ", output_format: "mp3", aigc_watermark: true }, [ok({ data: { status: 1 } })], PROXY],
  ["minimax/music-2.6", { prompt: "a song" }, [ok({ base_resp: { status_code: 1004, status_msg: "auth failed" } })]],
  ["minimax/music-2.6", { prompt: "a song" }, [ok({ base_resp: { status_code: 2013 } })]],
  ["minimax/music-2.6", { prompt: "a song" }, [ok({ data: { status: 2, audio: "  " } })]],
  ["minimax/music-2.6", { prompt: "a song" }, [status(429, { base_resp: { status_code: 1002, status_msg: "rate limited" } })]],
  ["minimax/music-2.6", { prompt: "a song" }, [status(500, "not json")]],
  ["minimax/music-2.6", { prompt: "a song" }, [ok("")]],
  ["minimax/music-2.6", { prompt: "a song", output_format: "hex" }, [ok({ data: { audio: "zz" } })]],
  ["minimax/music-2.6", { prompt: "a song" }, [{ throw: true }]],
  // ComfyUI: the audio workflow at the account's base.
  ["comfyui/stable-audio-open", { prompt: "a song" }, [ok({ prompt_id: "p1" }), status(500, "busy"), ok({ p1: { outputs: {} } }), ok({ p1: { outputs: { "7": { audio: [{ filename: "a.flac", subfolder: "audio", type: "output" }] }, "2": { images: [{ filename: "b.png" }] } } } }), media("A"), media("B")]],
  ["comfyui/musicgen-medium", { prompt: "a song", duration: "30", steps: 0, cfg_scale: 4.5, negative_prompt: "noise" }, [ok({ prompt_id: "p2" }), ok({ p2: { outputs: { "7": { audio: [{ filename: "c d.flac" }] } } } }), media("C")]],
  ["comfyui/stable-audio-open", { prompt: "a song" }, [status(400, "bad workflow")]],
  ["comfyui/stable-audio-open", { prompt: "a song" }, [ok({ prompt_id: "p4" }), ok({ p4: { outputs: { "7": { audio: [{ filename: "a.flac" }] } } } }), status(404, "gone")]],
  ["comfyui/stable-audio-open", { prompt: "a song" }, [{ throw: true }]],
];

const results = [];
for (const [model, fields, responses, providerSpecificData] of cases) {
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
  const result = await handleMusicGeneration({ body, credentials, log: null });
  const prefix = model.includes("/") ? model.split("/")[0] : Object.keys(MUSIC_PROVIDERS).find((id) => MUSIC_PROVIDERS[id].models.some((entry) => entry.id === model));
  // The base the handler used: the registry's, or MiniMax's endpoint override.
  const base = (providerSpecificData?.baseUrl ?? MUSIC_PROVIDERS[prefix].baseUrl).replace(/\/$/, "");
  if (result?.data && typeof result.data.created === "number" && result.data.created > 1000) {
    result.data.created = "now";
  }
  const recorded = answers.map((answer) => (answer.throw ? { throw: true } : { status: answer.status, body: answer.text }));
  results.push({ model, body: fields, base, responses: recorded, requests: seen, result });
}

writeFileSync(out, `${JSON.stringify({ handlers: results }, null, 2)}\n`);
