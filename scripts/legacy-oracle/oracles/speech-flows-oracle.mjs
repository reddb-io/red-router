// Legacy speech handlers whose request or answer the native router shapes
// itself (`handleAudioSpeech` branches `hyperbolic`, `nvidia-tts`,
// `huggingface-tts`, `inworld`, `gemini-tts`, `minimax-tts`,
// `xiaomi-mimo-tts`, `kie-audio` and `aws-polly`, and the local and keyless
// engines `selfhosted-tts`, `coqui`, `tortoise`, `gtts` and `edge-tts`), run end to end against scripted provider
// answers: each case records the request the handler sent and the response it
// returned (status, content type, body bytes as base64). Nothing leaves the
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
  for (const [name, value] of Object.entries(init.headers ?? {})) headers[name.toLowerCase()] = String(value);
  seen.push({ method: init.method ?? "GET", url: String(url), headers, body: typeof init.body === "string" ? init.body : null });
  const next = script.shift();
  if (!next || next.throw) throw new TypeError("fetch failed");
  const responseHeaders = new Headers(next.type ? { "content-type": next.type } : {});
  for (const cookie of next.cookies ?? []) responseHeaders.append("set-cookie", cookie);
  return new Response(new Uint8Array(Buffer.from(next.text, "latin1")), {
    status: next.status ?? 200,
    headers: responseHeaders,
  });
};

globalThis.__oracleFetch = mockFetch;
const { handleAudioSpeech } = await import(`${root}open-sse/handlers/audioSpeech.ts`);
const { AUDIO_SPEECH_PROVIDERS } = await import(`${root}open-sse/config/audioRegistry.ts`);
globalThis.fetch = mockFetch;

const json = (body) => ({ body: JSON.stringify(body), type: "application/json" });
const audio = (text, type) => ({ body: text, type });
const status = (code, body) => ({ status: code, body: typeof body === "string" ? body : JSON.stringify(body), type: "application/json" });
const b64 = (text) => Buffer.from(text, "latin1").toString("base64");
const hex = (text) => Buffer.from(text, "latin1").toString("hex");
const inline = (data, mimeType) => json({ candidates: [{ content: { parts: [{ text: "x" }, { inlineData: { data, ...(mimeType ? { mimeType } : {}) } }] } }] });
const record = (data) => json({ code: 200, data });
// AWS SigV4 reads the clock: the Polly cases run at a fixed instant.
const FIXED_NOW = Date.UTC(2026, 11, 2, 10, 20, 30);
const polly = (psd, extra = {}) => ({
  credentials: { apiKey: "secret", providerSpecificData: { accessKeyId: "AKIDEXAMPLE", ...psd } },
  key: `AKIDEXAMPLE:secret${psd.sessionToken ? `:${psd.sessionToken}` : ""}`,
  now: FIXED_NOW,
  ...extra,
});

// gTTS batchexecute answers: the audio inside a "wrb.fr" entry for jQ1olc.
const wrb = (audioText) => ({
  body: `)]}'\n\n123\n${JSON.stringify([["wrb.fr", "jQ1olc", JSON.stringify([b64(audioText)]), null, null, null, "generic"], ["di", 42]])}\n25\n${JSON.stringify([["e", 4, null, null, 123]])}\n`,
  type: "application/json; charset=utf-8",
});
const LONG = "The quick brown fox jumps over the lazy dog near the riverbank while the sun sets slowly behind the distant hills tonight.";
// Edge TTS: the Bing translator page, then the synthesized audio (at least 1 KiB).
const page = (cookies = ["MUID=abc123; path=/; secure", "SRCHD=AF=NOFORM; domain=.bing.com; path=/"]) => ({
  body: '<html><script>var params_AbusePreventionHelper = [1700000000000,"TOKEN-abc",3600000];</script></html>',
  type: "text/html",
  cookies,
});
const mp3 = (fill) => audio(`ID3${fill.repeat(1100)}`, "audio/mpeg");
const KEYLESS = { credentials: null };

const cases = [
  // Self-hosted OpenAI-compatible TTS (the default body, bearer key)
  ["selfhosted-tts", "kokoro", { input: "Hello", voice: "af_bella", response_format: "wav", speed: 1.2 }, [audio("RIFF-kokoro", "audio/wav")]],
  ["selfhosted-tts", "kokoro", { input: "Hello", response_format: "flac" }, [audio("ID3-kokoro", null)]],
  ["selfhosted-tts", "kokoro", { input: "Hello" }, [status(500, { error: { message: "model not loaded" } })]],
  // Coqui (no authentication, `speaker_id` when a voice is named)
  ["coqui", "tts_models/en/ljspeech/tacotron2-DDC", { input: "Hello", voice: "p225" }, [audio("RIFF-coqui", "audio/x-wav")], KEYLESS],
  ["coqui", "tts_models/en/ljspeech/tacotron2-DDC", { input: "Hello" }, [audio("RIFF-coqui", null)], KEYLESS],
  ["coqui", "tts_models/en/ljspeech/tacotron2-DDC", { input: "Hello" }, [status(500, "speaker not found")], KEYLESS],
  // Tortoise (the voice `random` unless named)
  ["tortoise", "tortoise-v2", { input: "Hello" }, [audio("RIFF-tortoise", null)], KEYLESS],
  ["tortoise", "tortoise-v2", { input: "Hello", voice: "tom" }, [audio("OGG-tortoise", "audio/ogg")], KEYLESS],
  ["tortoise", "tortoise-v2", { input: "Hello" }, [status(422, { detail: "bad voice" })], KEYLESS],
  // gTTS (Google Translate batchexecute, 100-unit chunks)
  ["gtts", "default", { input: "Hello world" }, [wrb("ID3-g1")], KEYLESS],
  ["gtts", "default", { input: `  ${LONG} `, voice: "pt-BR" }, [wrb("ID3-a"), wrb("ID3-b")], KEYLESS],
  ["gtts", "fr", { input: "Bonjour" }, [wrb("ID3-fr")], KEYLESS],
  ["gtts", "default", { input: "Hi", voice: "INVALID!" }, [wrb("ID3-en")], KEYLESS],
  ["gtts", "default", { input: "x".repeat(150) }, [wrb("ID3-h1"), wrb("ID3-h2")], KEYLESS],
  ["gtts", "default", { input: "Hello" }, [{ status: 429, body: "Too many requests", type: "text/html" }], KEYLESS],
  ["gtts", "default", { input: "Hello" }, [{ status: 503, body: "", type: null }], KEYLESS],
  ["gtts", "default", { input: "Hello" }, [json({ nothing: true })], KEYLESS],
  ["gtts", "default", { input: `${LONG} more` }, [wrb("ID3-ok"), { status: 500, body: "later failure", type: "text/plain" }], KEYLESS],
  ["gtts", "default", { input: "Hello" }, [{ throw: true, body: "" }], KEYLESS],
  ["gtts", "default", { input: "   " }, [], KEYLESS],
  // Edge TTS (Bing token page, SSML, one retry on 429/403)
  ["edge-tts", "default", { input: "Hello <b>&", voice: " en-US-AvaNeural " }, [page(), mp3("a")], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Xin chao" }, [page([]), mp3("b")], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Hi", voice: "en-US-JennyFemaleNeural" }, [page(), status(429, "slow down"), page(["MUID=fresh"]), mp3("c")], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Hi", voice: "en-GB-RyanNeural" }, [page(), status(403, "no"), page(), { status: 403, body: "x".repeat(300), type: "text/plain" }], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Hi" }, [{ status: 500, body: "down", type: "text/html" }], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Hi" }, [{ body: "<html>no token</html>", type: "text/html" }], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Hi" }, [page(), audio("ID3-short", "audio/mpeg")], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Hi" }, [page(), { status: 400, body: "", type: null }], { ...KEYLESS, clock: true }],
  ["edge-tts", "default", { input: "Hi" }, [page(), { throw: true, body: "" }], { ...KEYLESS, clock: true }],
  // Hyperbolic
  ["hyperbolic", "melo-tts", { input: "Hello", voice: "nova" }, [json({ audio: b64("ID3-hyperbolic") })]],
  ["hyperbolic", "melo-tts", { input: "Hello" }, [status(401, { error: { message: "bad key" } })]],
  // NVIDIA
  ["nvidia", "nvidia/fastpitch", { input: "Hello" }, [audio("RIFF-nv", "audio/x-wav")]],
  ["nvidia", "nvidia/fastpitch", { input: "Hello", voice: "English-US.Female-1" }, [audio("RIFF-nv", null)]],
  ["nvidia", "nvidia/fastpitch", { input: "Hello" }, [status(422, { detail: "bad voice" })]],
  // Hugging Face
  ["huggingface", "facebook/mms-tts-eng", { input: "Hello" }, [audio("RIFF-hf", "audio/flac")]],
  ["huggingface", "facebook/mms-tts-eng", { input: "Hello" }, [audio("RIFF-hf", null)]],
  ["huggingface", "a/../b", { input: "Hello" }, []],
  ["huggingface", "facebook/mms-tts-eng", { input: "Hello" }, [status(503, { error: "loading" })]],
  // Inworld
  ["inworld", "inworld-tts-1", { input: "Hello", voice: "Ashley" }, [json({ audioContent: b64("ID3-inworld") })]],
  ["inworld", "inworld-tts-1", { input: "Hello", response_format: "WAV" }, [json({ audioContent: b64("RIFF-inworld"), contentType: "audio/x-wav" })]],
  ["inworld", "inworld-tts-1-max", { input: "Hello", response_format: "pcm", voice: "" }, [json({})]],
  ["inworld", "inworld-tts-1", { input: "Hello", response_format: "flac" }, []],
  ["inworld", "inworld-tts-1", { input: "Hello", response_format: "opus" }, [status(400, { message: "bad voice" })]],
  // Gemini TTS (registry "google", the gemini account's key)
  ["gemini", "gemini-2.5-flash-preview-tts", { input: "Hello", voice: " Puck " }, [inline(b64("PCMDATA!"), "audio/L16;codec=pcm;rate=16000")], { registry: "google" }],
  ["gemini", "gemini-2.5-flash-preview-tts", { input: "Hello", voice: "  " }, [inline(b64("PCM"))], { registry: "google" }],
  ["gemini", "gemini-2.5-pro-preview-tts", { input: "Hello" }, [json({ candidates: [{ content: { parts: [{ text: "no audio" }] } }] })], { registry: "google" }],
  ["gemini", "gemini-2.5-flash-preview-tts", { input: "Hello" }, [status(429, { error: { message: "quota" } })], { registry: "google" }],
  // MiniMax T2A v2
  ["minimax", "speech-2.8-hd", { input: "Hello", voice: "Calm_Woman", speed: 1.25 }, [json({ data: { audio: hex("ID3-minimax") }, base_resp: { status_code: 0, status_msg: "success" } })]],
  ["minimax", "speech-2.8-hd", { input: "Hello", speed: "fast" }, [json({ data: { audio: "" }, base_resp: { status_code: 0 } })]],
  ["minimax", "speech-2.8-hd", { input: "Hello" }, [json({ data: { audio: "abc" } })]],
  ["minimax", "speech-2.8-hd", { input: "Hello" }, [json({ data: { audio: "zz" } })]],
  ["minimax", "speech-2.8-hd", { input: "Hello" }, [json({ baseResp: { statusCode: "1004", statusMsg: "auth failed" } })]],
  ["minimax", "speech-2.8-hd", { input: "Hello" }, [json({ base_resp: { status_code: 2013 }, message: "bad params" })]],
  ["minimax", "speech-2.8-hd", { input: "Hello" }, [json({ base_resp: { status_code: 1 } })]],
  ["minimax", "speech-2.8-hd", { input: "Hello" }, [{ body: "not json", type: "text/plain" }]],
  ["minimax", "speech-2.8-hd", { input: "Hello" }, [status(401, { base_resp: { status_code: 1004 }, message: "unauthorized" })]],
  // Xiaomi MiMo (chat/completions with an audio config)
  ["xiaomi-mimo", "mimo-v2.5-tts", { input: "Hello", voice: "default_en" }, [json({ choices: [{ message: { audio: { data: b64("ID3-mimo") } } }] })]],
  ["xiaomi-mimo", "mimo-v2.5-tts", { input: "Hello", response_format: "WAV" }, [audio("RIFF-mimo", "audio/x-wav")]],
  ["xiaomi-mimo", "mimo-v2.5-tts", { input: "Hello", response_format: "audio/mpeg" }, [json({ data: [{ b64_json: b64("ID3-data") }] })]],
  ["xiaomi-mimo", "mimo-v2.5-tts", { input: "Hello" }, [json({ audio_content: ` ${b64("ID3-content")} ` })]],
  ["xiaomi-mimo", "mimo-v2.5-tts", { input: "Hello" }, [json({ choices: [{ message: { content: "no audio" } }] })]],
  ["xiaomi-mimo", "mimo-v2.5-tts", { input: "Hello", response_format: "flac" }, []],
  ["xiaomi-mimo", "mimo-v2.5-tts", { input: "Hello" }, [status(500, { error: { message: "busy" } })]],
  ["xiaomi-mimo-token-plan", "mimo-v2-tts", { input: "Hello" }, [json({ output_audio: { b64_json: b64("ID3-tp") } })]],
  // Kie (createTask, recordInfo polling, the audio download)
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello", voice: "nova", stability: 0.25, timestamps: true, previous_text: "Before", language_code: "en" }, [json({ code: 200, data: { taskId: "task-1" } }), record({ state: "waiting" }), record({ state: "success", resultJson: JSON.stringify({ resultUrls: ["https://cdn.kie.example/a.png", "https://cdn.kie.example/a.mp3"] }) }), audio("ID3-kie", "audio/mpeg")]],
  ["kie", "elevenlabs/text-to-speech-turbo-2-5", { input: "Hello", voice: " Adam ", callBackUrl: "https://hooks.example/kie", speed: 1.5 }, [json({ taskId: 42 }), record({ successFlag: 1, response: { audio_url: "https://cdn.kie.example/b.wav" } }), audio("RIFF-kie", null)]],
  ["kie", "elevenlabs/sound-effect-v2", { input: "Boom" }, [json({ data: { audioUrl: "https://cdn.kie.example/c.mp3" } }), audio("ID3-direct", "audio/ogg")]],
  ["kie", "elevenlabs/sound-effect-v2", { input: "Boom" }, [json({ msg: "quota exceeded" })]],
  ["kie", "elevenlabs/sound-effect-v2", { input: "Boom" }, [json({})]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [status(401, "Invalid API key")]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [status(500, "")]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [{ throw: true, body: "" }]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [json({ data: { taskId: "t3" } }), record({ state: "fail", failMsg: "bad text" })]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [json({ data: { taskId: "t4" } }), record({ status: "SUCCESS", resultJson: { resultUrls: ["https://cdn.kie.example/x.jpg"] } })]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [json({ data: { taskId: "t5" } }), status(403, { msg: "forbidden" })]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [json({ data: { taskId: "t6" } }), { throw: true, body: "" }]],
  ["kie", "elevenlabs/text-to-speech-multilingual-v2", { input: "Hello" }, [json({ data: { taskId: "t7" } }), record({ state: "success", resultJson: "{bad", response: [{ stream_audio_url: "https://cdn.kie.example/s.mp3" }] }), status(404, "gone")]],
  // AWS Polly (SigV4 at a fixed instant)
  ["aws-polly", "neural", { input: "Hello" }, [audio("ID3-polly", "audio/mpeg")], polly({})],
  ["aws-polly", "generative", { input: " <speak>Hi</speak>", voice: "Matthew", response_format: "wav", language_code: "en-US" }, [audio("PCM-polly", null)], polly({ region: "eu-west-1", sessionToken: "TOKEN" }, { base: "https://polly.eu-west-1.amazonaws.com" })],
  ["aws-polly", "unknown-engine", { input: "<speak>x</speak>", text_type: "TEXT", response_format: "opus", sample_rate: "24000" }, [audio("OGG", "audio/ogg")], polly({})],
  ["aws-polly", "standard", { input: "Hello", response_format: "ogg", sampleRate: 8000, textType: "ssml" }, [audio("OGG", null)], polly({})],
  ["aws-polly", "long-form", { input: "Hello", response_format: "json" }, [status(400, { message: "Unsupported engine" })], polly({})],
  ["aws-polly", "neural", { input: "Hello" }, [], polly({ accessKeyId: " " }, { key: "secret" })],
];

const results = [];
let tick = 0;
const RealDate = Date;
class FixedDate extends RealDate {
  constructor(...args) {
    super(...(args.length ? args : [FIXED_NOW]));
  }
  static now() {
    return FIXED_NOW;
  }
}
for (const [provider, model, fields, responses, options = {}] of cases) {
  script = responses.map((response) => ({ ...response, text: response.body }));
  seen = [];
  const registry = AUDIO_SPEECH_PROVIDERS[options.registry ?? provider];
  const body = { model: `${options.registry ?? provider}/${model}`, ...fields };
  if (options.now) globalThis.Date = FixedDate;
  // The Edge TTS token cache lasts five minutes: each case starts an hour on.
  if (options.clock) {
    tick += 1;
    const at = FIXED_NOW + tick * 3_600_000;
    globalThis.Date = class extends RealDate {
      static now() {
        return at;
      }
    };
  }
  let response;
  try {
    response = await handleAudioSpeech({
      body,
      credentials: options.credentials === undefined ? { apiKey: "secret" } : options.credentials,
      resolvedProvider: registry,
      resolvedModel: model,
    });
  } finally {
    globalThis.Date = RealDate;
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  results.push({
    provider,
    model,
    base: options.base ?? registry.baseUrl,
    ...(options.key ? { key: options.key } : {}),
    ...(options.now ? { now: options.now / 1000 } : {}),
    body: fields,
    responses: responses.map((response) => ({ status: response.status ?? 200, body: response.body, type: response.type ?? null, ...(response.cookies ? { cookies: response.cookies } : {}), ...(response.throw ? { throw: true } : {}) })),
    requests: seen,
    result: {
      status: response.status,
      type: response.headers.get("content-type"),
      body: response.status === 200 ? bytes.toString("base64") : bytes.toString("utf8"),
    },
  });
}

writeFileSync(out, `${JSON.stringify({ cases: results }, null, 2)}\n`);
