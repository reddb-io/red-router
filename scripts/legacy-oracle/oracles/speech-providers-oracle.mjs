// Legacy /v1/audio/speech provider requests of `handleAudioSpeech` for the
// speech-only providers whose audio passes through (Deepgram, ElevenLabs,
// Cartesia, Soniox, PlayHT): the URL, headers and JSON body each handler
// sends for a validated request, or its 400. The handler module imports the
// whole provider stack, so the handlers are taken from its source text and run
// with a recording `fetch`.
import { readFileSync, writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const ts = (await import("typescript")).default;
const { fileURLToPath } = await import("node:url");
const read = (relative) =>
  readFileSync(fileURLToPath(`${root}${relative}`), "utf8").replace(/\r\n/g, "\n");
const functionSource = (source, name) => {
  const start = source.search(new RegExp(`(export )?(async )?function ${name}\\(`));
  if (start < 0) throw new Error(`missing ${name}`);
  const end = source.indexOf("\n}\n", start);
  return source.slice(start, end + 2).replace(/^export /, "");
};
const between = (source, from, to) => {
  const start = source.indexOf(from);
  const end = source.indexOf(to, start);
  if (start < 0 || end < 0) throw new Error(`missing ${from}`);
  return source.slice(start, end);
};
const transpile = (code) =>
  ts.transpileModule(code, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;

const schemas = await import(`${root}src/shared/validation/schemas/apiV1.ts`);
const { buildAuthHeaders } = await import(`${root}open-sse/config/registryUtils.ts`);
const { errorResponse } = await import(`${root}open-sse/utils/error.ts`);
const { upstreamErrorResponse, audioStreamResponse } = await import(
  `${root}open-sse/utils/audioResponse.ts`
);
const { resolveElevenLabsVoiceId } = await import(`${root}open-sse/handlers/elevenLabsVoiceMap.ts`);

const speech = read("open-sse/handlers/audioSpeech.ts");
const code = [
  functionSource(speech, "isValidPathSegment"),
  functionSource(speech, "handleDeepgramSpeech"),
  between(speech, "const SONIOX_DEFAULT_VOICE", "/**\n * Handle Soniox TTS"),
  functionSource(speech, "handleSonioxSpeech"),
  functionSource(speech, "handleElevenLabsSpeech"),
  functionSource(speech, "handleCartesiaSpeech"),
  functionSource(speech, "handlePlayHtSpeech"),
].join("\n");
let captured = null;
const recordingFetch = async (url, init) => {
  captured = { url: String(url), headers: init.headers, body: JSON.parse(init.body) };
  return new Response("audio", { status: 200, headers: { "content-type": "audio/mpeg" } });
};
const handlers = new Function(
  "fetch",
  "buildAuthHeaders",
  "errorResponse",
  "upstreamErrorResponse",
  "audioStreamResponse",
  "resolveElevenLabsVoiceId",
  `${transpile(code)}\nreturn { deepgram: handleDeepgramSpeech, soniox: handleSonioxSpeech, elevenlabs: handleElevenLabsSpeech, cartesia: handleCartesiaSpeech, playht: handlePlayHtSpeech };`
)(
  recordingFetch,
  buildAuthHeaders,
  errorResponse,
  upstreamErrorResponse,
  audioStreamResponse,
  resolveElevenLabsVoiceId
);

// The legacy audioRegistry entries of these providers.
const providers = {
  deepgram: { id: "deepgram", baseUrl: "https://api.deepgram.com/v1/speak", authType: "apikey", authHeader: "token" },
  elevenlabs: { id: "elevenlabs", baseUrl: "https://api.elevenlabs.io/v1/text-to-speech", authType: "apikey", authHeader: "xi-api-key" },
  cartesia: { id: "cartesia", baseUrl: "https://api.cartesia.ai/tts/bytes", authType: "apikey", authHeader: "x-api-key" },
  soniox: { id: "soniox", baseUrl: "https://tts-rt.soniox.com/tts", authType: "apikey", authHeader: "bearer" },
  playht: { id: "playht", baseUrl: "https://api.play.ht/api/v2/tts/stream", authType: "apikey", authHeader: "playht" },
};

const base = { input: "  Hello there  " };
const matrix = {
  deepgram: [
    ["aura-asteria-en", base],
    ["aura-2-thalia-en", { ...base, voice: "nova", response_format: "wav", speed: 2 }],
  ],
  elevenlabs: [
    ["eleven_multilingual_v2", base],
    ["eleven_multilingual_v2", { ...base, voice: "" }],
    ["eleven_multilingual_v2", { ...base, voice: "  " }],
    ["eleven_multilingual_v2", { ...base, voice: null }],
    ["eleven_turbo_v2_5", { ...base, voice: "echo" }],
    ["eleven_turbo_v2_5", { ...base, voice: "SHIMMER" }],
    ["eleven_turbo_v2_5", { ...base, voice: "Rachel" }],
    ["eleven_turbo_v2_5", { ...base, voice: " Bella " }],
    ["eleven_turbo_v2_5", { ...base, voice: "pNInz6obpgDQGcFmaJgB" }],
    ["eleven_turbo_v2_5", { ...base, voice: "short" }],
    ["eleven_turbo_v2_5", { ...base, voice: "a".repeat(33) }],
    ["eleven_turbo_v2_5", { ...base, voice: "../../admin" }],
    ["eleven_turbo_v2_5", { ...base, voice: "a//b" }],
    ["eleven_turbo_v2_5", { ...base, voice: 7 }],
    ["eleven_turbo_v2_5", { ...base, voice: { id: "x" } }],
  ],
  cartesia: [
    ["sonic-3", base],
    ["sonic-2", { ...base, voice: "voice-uuid", response_format: "wav" }],
    ["sonic-2", { ...base, voice: "", response_format: "WAV" }],
    ["sonic-2", { ...base, voice: 5, response_format: "opus" }],
  ],
  soniox: [
    ["tts-rt-v1", base],
    ["tts-rt-v1", { ...base, voice: "alloy", response_format: "pcm" }],
    ["tts-rt-v1", { ...base, voice: " Maya ", language: " de ", response_format: "wav" }],
    ["tts-rt-v1", { ...base, voice: 3, language: "  ", response_format: "OGG" }],
    ["tts-rt-v1", { ...base, voice: "", language: 4, response_format: 5 }],
  ],
  playht: [
    ["PlayDialog", base],
    ["Play3.0-mini", { ...base, voice: "s3://voice/manifest.json", response_format: "wav", speed: 1.5 }],
    ["Play3.0-mini", { ...base, voice: "", response_format: "", speed: 0 }],
  ],
};
const keys = {
  deepgram: ["dg-key"],
  elevenlabs: ["el-key"],
  cartesia: ["ca-key"],
  soniox: ["so-key"],
  playht: ["user-1:ph-key", "only-key", "user-2:ph-key:extra", ":ph-key", "user-3:"],
};

const cases = [];
for (const [provider, entries] of Object.entries(matrix)) {
  for (const [index, [model, raw]] of entries.entries()) {
    const parsed = schemas.v1AudioSpeechSchema.safeParse({ model: `${provider}/${model}`, ...raw });
    if (!parsed.success) throw new Error(`invalid oracle body ${JSON.stringify(raw)}`);
    const providerKeys = provider === "playht" && index === 0 ? keys.playht : keys[provider];
    for (const key of providerKeys) {
      captured = null;
      const response = await handlers[provider](providers[provider], parsed.data, model, key);
      if (!captured) {
        const payload = await response.json();
        cases.push({ provider, model, key, body: parsed.data, status: response.status, message: payload.error.message });
        continue;
      }
      const headers = Object.fromEntries(
        Object.entries(captured.headers).map(([name, value]) => [name.toLowerCase(), value])
      );
      cases.push({ provider, model, key, body: parsed.data, request: { url: captured.url, headers, body: captured.body } });
    }
  }
}

writeFileSync(out, `${JSON.stringify({ cases }, null, 1)}\n`);
