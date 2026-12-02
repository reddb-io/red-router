// Legacy transcription handlers of the provider formats other than the
// OpenAI-compatible default and OpenRouter (`handleAudioTranscription`
// branches `deepgram`, `assemblyai`, `gladia`, `soniox`, `nvidia-asr`,
// `huggingface-asr`, `kie-audio`, `rev-ai` and `speechmatics`), run end to end against
// scripted provider answers: each case records the requests the handler sent
// (method, URL, headers, body with the multipart boundary replaced by
// `BOUNDARY`) and the response it returned. Timers advance a virtual clock, so
// the polling deadlines replay exactly; nothing leaves the process.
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

// The virtual clock: a timer advances it by its delay and fires at once.
let clock = 1_700_000_000_000;
Date.now = () => clock;
const realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (fn, ms, ...args) => {
  clock += Number(ms) || 0;
  return realSetTimeout(fn, 0, ...args);
};

const BOUNDARY = /----OmniRouteAudioBoundary[0-9a-z]+/g;
const latin1 = (bytes) => Buffer.from(bytes).toString("latin1").replace(BOUNDARY, "BOUNDARY");
const recordBody = (body) => {
  if (body == null) return null;
  if (typeof body === "string") return body;
  if (body instanceof ArrayBuffer) return latin1(new Uint8Array(body));
  if (ArrayBuffer.isView(body)) return latin1(new Uint8Array(body.buffer, body.byteOffset, body.byteLength));
  return `[${typeof body}]`;
};

let script = [];
let seen = [];
const mockFetch = async (url, init = {}) => {
  const headers = {};
  for (const [name, value] of Object.entries(init.headers ?? {})) headers[name.toLowerCase()] = String(value).replace(BOUNDARY, "BOUNDARY");
  seen.push({ method: init.method ?? "GET", url: String(url), headers, body: recordBody(init.body) });
  const next = script.shift();
  if (!next || next.throw) throw new TypeError("fetch failed");
  return new Response(next.text, {
    status: next.status ?? 200,
    headers: { "content-type": next.type ?? "application/json" },
  });
};

globalThis.__oracleFetch = mockFetch;
const { handleAudioTranscription } = await import(`${root}open-sse/handlers/audioTranscription.ts`);
const { AUDIO_TRANSCRIPTION_PROVIDERS } = await import(`${root}open-sse/config/audioRegistry.ts`);
globalThis.fetch = mockFetch;

const ok = (body) => ({ body });
const status = (code, body) => ({ status: code, body });
const text = (body) => ({ body, type: "text/plain" });
const times = (count, answer) => Array.from({ length: count }, () => answer);

const MP3 = { name: "a.MP3", type: "", data: "ID3-AUDIO" };
const WAV = { name: "voice.opus", type: "audio/wav", data: "RIFF-AUDIO" };

const cases = [
  // Deepgram
  ["deepgram", "nova-3", [["language", " pt "]], MP3, [ok({ results: { channels: [{ alternatives: [{ transcript: "ola mundo" }] }] } })]],
  ["deepgram", "nova-2", [], { name: "clip.mp4", type: "video/mp4", data: "MP4" }, [ok({ results: { channels: [] } })]],
  ["deepgram", "nova-3", [["language", "  "]], { name: "x", type: "audio/WAV", data: "W" }, [ok({ results: { channels: [{ alternatives: [{ transcript: "" }] }] } })]],
  ["deepgram", "nova-3", [], { name: "noext", type: "application/x-thing", data: "B" }, [status(401, { err_msg: "bad key" })]],
  ["deepgram", "nova-3", [], { name: "a.flac", type: "", data: "F" }, [status(500, "")]],
  ["deepgram", "nova-3", [], { name: "", type: "", data: "N" }, [{ throw: true }]],
  // AssemblyAI
  ["assemblyai", "universal-2", [], MP3, [ok({ upload_url: "https://cdn.assemblyai.com/u1" }), ok({ id: "t1" }), status(500, "busy"), ok({ status: "queued" }), ok({ status: "completed", text: "hello" })]],
  ["assemblyai", "universal-2", [], MP3, [status(401, { error: "Unauthorized" })]],
  ["assemblyai", "universal-3-pro", [], WAV, [ok({ upload_url: "https://cdn.assemblyai.com/u2" }), status(400, { error: "bad model" })]],
  ["assemblyai", "universal-2", [], MP3, [ok({ upload_url: "https://cdn.assemblyai.com/u3" }), ok({ id: 7 }), ok({ status: "error", error: "bad audio" })]],
  ["assemblyai", "universal-2", [], MP3, [ok({}), ok({}), ok({ status: "completed", text: null })]],
  ["assemblyai", "universal-2", [], MP3, [ok({ upload_url: "u" }), ok({ id: "t6" }), ok({ status: "error" })]],
  ["assemblyai", "universal-2", [], MP3, [ok({ upload_url: "u" }), ok({ id: "t7" }), ...times(60, ok({ status: "processing" }))]],
  // Gladia
  ["gladia", "solaria-1", [], WAV, [ok({ audio_url: "https://api.gladia.io/file/1" }), ok({ result_url: "https://api.gladia.io/v2/pre-recorded/j1" }), ok({ status: "queued" }), ok({ status: "done", result: { transcription: { full_transcript: "hi there" } } })]],
  ["gladia", "solaria-mini", [], MP3, [ok({ audio_url: "https://api.gladia.io/file/2" }), ok({ id: "j2" })]],
  ["gladia", "solaria-1", [], MP3, [ok({ audio_url: "a" }), ok({ result_url: "https://api.gladia.io/v2/pre-recorded/j3" }), status(404, "x"), ok({ status: "error", error_code: "audio_too_long" })]],
  ["gladia", "solaria-1", [], MP3, [ok({ audio_url: "a" }), ok({ result_url: "https://api.gladia.io/v2/pre-recorded/j4" }), ok({ status: "done", result: {} })]],
  ["gladia", "solaria-1", [], MP3, [status(403, { message: "forbidden" })]],
  ["gladia", "solaria-1", [], MP3, [ok({ audio_url: "a" }), status(422, { detail: { message: "bad body" } })]],
  ["gladia", "solaria-1", [], MP3, [ok({ audio_url: "a" }), ok({ result_url: "https://api.gladia.io/v2/pre-recorded/j5" }), ...times(60, ok({ status: "processing" }))]],
  // Soniox
  ["soniox", "stt-async-v4", [], WAV, [ok({ id: "f1" }), ok({ id: "s1" }), ok({ status: "queued" }), ok({ status: "completed" }), ok({ text: "hello world", tokens: [{ text: "hello", start_ms: 0, end_ms: 400 }] })]],
  ["soniox", "stt-async-v5", [["enable_speaker_diarization", "true"], ["context", " meeting "], ["language", "pt"], ["timestamp_granularities[]", "word"], ["timestamp_granularities[]", "segment"]], MP3, [ok({ id: "f2" }), ok({ id: "s2" }), ok({ status: "completed" }), ok({ text: "", tokens: [{ text: "Oi", start_ms: 120, end_ms: 380, speaker: 1, language: "pt" }, { text: " tudo", start_ms: 400, end_ms: 700, speaker: 1 }, { text: " bem", start_ms: 900, end_ms: 1250, speaker: "2" }] })]],
  ["soniox", "stt-async-v4", [["response_format", "VERBOSE_JSON"]], MP3, [ok({ id: "f3" }), ok({ id: "s3" }), ok({ status: "completed" }), ok({ tokens: [{ text: "a ", start_ms: 10 }, { text: "b", end_ms: 1500, language: "" }, { text: "c", start_ms: 1600, end_ms: 1700, language: "en" }] })]],
  ["soniox", "stt-async-v4", [], MP3, [ok({ id: "f4" }), ok({ id: "s4" }), ok({ status: "error", error_message: "bad audio" })]],
  ["soniox", "stt-async-v4", [], MP3, [ok({ id: "f5" }), ok({ id: "s5" }), ok({ status: "completed" }), status(404, { message: "gone" })]],
  ["soniox", "stt-async-v4", [], MP3, [ok({ id: "f6" }), status(400, { error_message: "bad job" })]],
  ["soniox", "stt-async-v4", [["speaker_labels", "YES"], ["diarization", "no"]], MP3, [ok({ id: "f7" }), ok({ id: "s7" }), ok({ status: "completed" }), ok({ text: "x", tokens: [] })]],
  ["soniox", "stt-async-v4", [["diarization", "on"], ["timestamp_granularities[]", "Word"]], MP3, [ok({ id: "f8" }), ok({ id: "s8" }), ok({ status: "completed" }), ok({ tokens: [{ text: "a", start_ms: 0, end_ms: 100, speaker: null }, { text: "b", start_ms: 100, end_ms: 200, speaker: 0 }] })]],
  ["soniox", "stt-async-v4", [], MP3, [ok({ id: "f9" }), ok({ id: "s9" }), ...times(60, ok({ status: "processing" }))]],
  ["soniox", "stt-async-v4", [], MP3, [status(413, "too large")]],
  // NVIDIA
  ["nvidia", "nvidia/parakeet-ctc-1.1b-asr", [["language", "en"]], WAV, [ok({ text: "a" })]],
  ["nvidia", "openai/whisper-large-v3", [], MP3, [ok({ transcript: "b" })]],
  ["nvidia", "openai/whisper-large-v3", [], MP3, [ok({})]],
  ["nvidia", "openai/whisper-large-v3", [], MP3, [status(422, { detail: "bad" })]],
  // Hugging Face
  ["huggingface", "openai/whisper-large-v3", [], MP3, [ok({ text: "x" })]],
  ["huggingface", "a/../b", [], MP3, []],
  ["huggingface", "openai/whisper-large-v3-turbo", [], { name: "v.webm", type: "video/webm", data: "WEBM" }, [status(503, { error: "loading" })]],
  ["huggingface", "openai/whisper-large-v3", [], MP3, [ok({ text: 5 })]],
  // Rev AI
  ["rev-ai", "machine", [], WAV, [ok({ id: "j1" }), ok({ status: "in_progress" }), status(502, "x"), ok({ status: "transcribed" }), text("Speaker 0    00:00:00    hi")]],
  ["rev-ai", "fusion", [], MP3, [ok({ id: "j2" }), ok({ status: "failed", failure_detail: "bad media" })]],
  ["rev-ai", "machine", [], MP3, [status(401, { title: "Authorization has been denied" })]],
  ["rev-ai", "machine", [], MP3, [ok({ id: "j4" }), ok({ status: "transcribed" }), status(500, "")]],
  ["rev-ai", "low_cost", [], MP3, [ok({ id: "j5" }), ok({ status: "failed" })]],
  ["rev-ai", "machine", [], MP3, [ok({ id: "j6" }), ...times(60, ok({ status: "in_progress" }))]],
  // Speechmatics
  ["speechmatics", "enhanced", [], WAV, [ok({ id: "sm1" }), ok({ job: { status: "running" } }), ok({ job: { status: "done" } }), text("hello\n")]],
  ["speechmatics", "enhanced", [], MP3, [ok({})]],
  ["speechmatics", "standard", [], MP3, [ok({ id: "sm3" }), ok({ job: { status: "rejected", errors: [{ message: "bad file" }] } })]],
  ["speechmatics", "enhanced", [], MP3, [ok({ id: "sm4" }), ok({ job: { status: "rejected" } })]],
  ["speechmatics", "enhanced", [], MP3, [status(400, { error: "Bad Request", detail: "bad config" })]],
  ["speechmatics", "enhanced", [], MP3, [ok({ id: "sm6" }), ...times(60, ok({ job: { status: "running" } }))]],
  ["speechmatics", "enhanced", [], MP3, [ok({ id: "sm7" }), ok({ job: { status: "done" } }), text("")]],
  // Kie (createTask with the upload as base64, recordInfo polling)
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ code: 200, data: { taskId: "k1" } }), ok({ data: { state: "generating" } }), ok({ data: { state: "success", response: { text: "hello kie" } } })]],
  ["kie", "elevenlabs/speech-to-text", [], WAV, [ok({ taskId: 7 }), ok({ data: { successFlag: 1, resultText: "from result", text: "later" } })]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { taskId: "k3" } }), ok({ code: 200, text: "top", msg: "success", data: { response: "x" } })]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { taskId: "k4" } }), ok({ data: { state: "success", response: { text: 5 } } })]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { text: "direct" } })]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { taskId: "" }, text: "" })]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [status(401, "Invalid API key")]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [status(500, "")]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [{ throw: true }]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { taskId: "k5" } }), ok({ data: { state: "fail", failMsg: "bad audio" } })]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { taskId: "k6" } }), status(403, "denied")]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { taskId: "k7" } }), status(502, "")]],
  ["kie", "elevenlabs/speech-to-text", [], MP3, [ok({ data: { taskId: "k8" } }), { throw: true }]],
  ["kie", "elevenlabs/audio-isolation", [], MP3, [ok({ data: { taskId: "k9" } }), ...times(60, ok({ data: { state: "queuing" } }))]],
];

const results = [];
for (const [provider, model, fields, file, responses] of cases) {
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
  const formData = new FormData();
  formData.append("model", `${provider}/${model}`);
  for (const [name, value] of fields) formData.append(name, value);
  formData.append("file", new File([Buffer.from(file.data, "latin1")], file.name, { type: file.type }));
  let result;
  try {
    const response = await handleAudioTranscription({
      formData,
      credentials: { apiKey: "secret" },
      resolvedProvider: AUDIO_TRANSCRIPTION_PROVIDERS[provider],
      resolvedModel: model,
    });
    result = { status: response.status, body: await response.text() };
  } catch (error) {
    result = { thrown: String(error) };
  }
  const recorded = answers.map((answer) =>
    answer.throw ? { throw: true } : { status: answer.status, body: answer.text, ...(answer.type ? { type: answer.type } : {}) },
  );
  results.push({
    provider,
    model,
    base: AUDIO_TRANSCRIPTION_PROVIDERS[provider].baseUrl,
    fields,
    file,
    responses: recorded,
    requests: seen,
    result,
  });
}

writeFileSync(out, `${JSON.stringify({ cases: results }, null, 2)}\n`);
