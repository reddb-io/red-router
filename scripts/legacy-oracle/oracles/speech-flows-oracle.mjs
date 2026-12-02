// Legacy speech handlers whose request or answer the native router shapes
// itself (`handleAudioSpeech` branches `hyperbolic`, `nvidia-tts`,
// `huggingface-tts` and `inworld`), run end to end against scripted provider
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
  return new Response(new Uint8Array(Buffer.from(next.text, "latin1")), {
    status: next.status ?? 200,
    headers: next.type ? { "content-type": next.type } : {},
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

const cases = [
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
];

const results = [];
for (const [provider, model, fields, responses] of cases) {
  script = responses.map((response) => ({ ...response, text: response.body }));
  seen = [];
  const body = { model: `${provider}/${model}`, ...fields };
  const response = await handleAudioSpeech({
    body,
    credentials: { apiKey: "secret" },
    resolvedProvider: AUDIO_SPEECH_PROVIDERS[provider],
    resolvedModel: model,
  });
  const bytes = Buffer.from(await response.arrayBuffer());
  results.push({
    provider,
    model,
    base: AUDIO_SPEECH_PROVIDERS[provider].baseUrl,
    body: fields,
    responses: responses.map((response) => ({ status: response.status ?? 200, body: response.body, type: response.type ?? null })),
    requests: seen,
    result: {
      status: response.status,
      type: response.headers.get("content-type"),
      body: response.status === 200 ? bytes.toString("base64") : bytes.toString("utf8"),
    },
  });
}

writeFileSync(out, `${JSON.stringify({ cases: results }, null, 2)}\n`);
