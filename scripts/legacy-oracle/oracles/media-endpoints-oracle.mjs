// Legacy /v1/audio/speech, /v1/audio/translations and /v1/moderations request
// shaping: the route schemas (`v1AudioSpeechSchema`, `v1ModerationSchema`), the
// OpenAI-compatible speech body of `handleAudioSpeech`, the speech upstream
// error message (`upstreamErrorResponse`), the translation multipart fields of
// `handleAudioTranslation` and the moderation model registry.
import { readFileSync, writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const schemas = await import(`${root}src/shared/validation/schemas/apiV1.ts`);
// Legacy validateBody (helpers.ts imports next): any schema failure is "Invalid request".
const validateBody = (schema, body) => {
  const result = schema.safeParse(body);
  return result.success ? { success: true, data: result.data } : { success: false, error: { message: "Invalid request" } };
};
const isValidationFailure = (validation) => validation.success === false;
// The handlers import the whole provider stack, so the pieces under test are
// taken from their source text and transpiled: normalizeSpeechResponseFormat and
// the default (OpenAI-compatible) speech body, the translation extra fields, and
// buildMultipartBody with its file-name helpers.
const ts = (await import("typescript")).default;
const { fileURLToPath } = await import("node:url");
const read = (relative) => readFileSync(fileURLToPath(`${root}${relative}`), "utf8").replace(/\r\n/g, "\n");
const functionSource = (source, name) => {
  const start = source.search(new RegExp(`(export )?(async )?function ${name}\\(`));
  if (start < 0) throw new Error(`missing ${name}`);
  const end = source.indexOf("\n}\n", start);
  return source.slice(start, end + 2).replace(/^export /, "");
};
const transpile = (code) => ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
const speechSource = read("open-sse/handlers/audioSpeech.ts");
const defaultBranch = speechSource.slice(speechSource.indexOf("// Default: OpenAI-compatible JSON"));
const speechLiteral = defaultBranch.match(/body: JSON\.stringify\((\{[\s\S]*?\})\),\s*\}\);/)[1];
const speechBody = new Function(
  "body",
  "modelId",
  `${transpile(functionSource(speechSource, "normalizeSpeechResponseFormat"))}\nreturn ${speechLiteral};`
);
const translationSource = read("open-sse/handlers/audioTranslation.ts");
const extraKeys = JSON.parse(translationSource.match(/for \(const key of (\[[^\]]*\])\)/)[1]);
const transcriptionSource = read("open-sse/handlers/audioTranscription.ts");
const buildMultipartBody = new Function(
  `${transpile(["normalizeUploadExtension", "getUploadedFileName", "buildMultipartBody"].map((name) => functionSource(transcriptionSource, name)).join("\n"))}\nreturn buildMultipartBody;`
)();
// Legacy handleAudioTranslation up to the upstream call.
const handleAudioTranslation = async ({ formData, resolvedModel }) => {
  const fileEntry = formData.get("file");
  if (!(fileEntry instanceof Blob)) return { status: 400, message: "file is required" };
  const extraFields = {};
  for (const key of extraKeys) {
    const val = formData.get(key);
    if (val !== null && val !== undefined) extraFields[key] = String(val);
  }
  captured = await buildMultipartBody(fileEntry, { model: resolvedModel, ...extraFields });
  captured.headers = { "Content-Type": captured.contentType };
  return { status: 200 };
};
const { upstreamErrorResponse } = await import(`${root}open-sse/utils/audioResponse.ts`);
const { parseModerationModel, getModerationProvider } = await import(`${root}open-sse/config/moderationRegistry.ts`);

let captured = null;

const speechBodies = [
  null,
  [],
  "text",
  {},
  { model: "openai/tts-1" },
  { model: "openai/tts-1", input: "" },
  { model: "openai/tts-1", input: "   " },
  { model: "openai/tts-1", input: 5 },
  { model: "", input: "hi" },
  { model: "  ", input: "hi" },
  { model: 7, input: "hi" },
  { model: "x".repeat(200), input: "hi" },
  { model: "x".repeat(201), input: "hi" },
  { model: "  openai/tts-1  ", input: "  Hello there \n" },
  { model: "openai/tts-1", input: "hi", voice: "nova" },
  { model: "openai/tts-1", input: "hi", voice: "" },
  { model: "openai/tts-1", input: "hi", voice: null },
  { model: "openai/tts-1", input: "hi", voice: 0 },
  { model: "openai/tts-1", input: "hi", voice: { id: "custom" } },
  { model: "openai/tts-1", input: "hi", response_format: "WAV" },
  { model: "openai/tts-1", input: "hi", response_format: "ogg" },
  { model: "openai/tts-1", input: "hi", response_format: "OGG" },
  { model: "openai/tts-1", input: "hi", response_format: "" },
  { model: "openai/tts-1", input: "hi", response_format: 3 },
  { model: "openai/tts-1", input: "hi", speed: 0 },
  { model: "openai/tts-1", input: "hi", speed: 1.5 },
  { model: "openai/tts-1", input: "hi", speed: "2" },
  { model: "openai/tts-1", input: "hi", speed: false },
  { model: "openai/tts-1", input: "hi", speed: null, extra: true },
];
const bodies = [];
for (const body of speechBodies) {
  const validation = validateBody(schemas.v1AudioSpeechSchema, body);
  if (isValidationFailure(validation)) {
    bodies.push({ body, result: null, message: validation.error.message });
    continue;
  }
  bodies.push({ body, result: JSON.parse(JSON.stringify(speechBody(validation.data, validation.data.model))) });
}

const errorTexts = [
  "",
  "plain failure",
  "null",
  "{}",
  '{"err_msg":"minimax style"}',
  '{"error":{"message":"openai style"}}',
  '{"error":"string error"}',
  '{"error":{"message":""},"message":"top"}',
  '{"detail":"fastapi detail"}',
  '{"detail":{"message":"nested detail"}}',
  '{"detail":[{"msg":"x"}]}',
  '{"message":0,"detail":"after zero"}',
  '{"message":42}',
  '{"message":["a","b"]}',
  '{"message":{"a":1}}',
  '{"error":{"code":5}}',
];
const errors = [];
for (const status of [400, 429]) {
  for (const text of errorTexts) {
    const response = upstreamErrorResponse(new Response(text, { status }), text);
    const payload = await response.json();
    errors.push({ status, text, message: payload.error.message, code: payload.error.code });
  }
}

const translationForms = [
  [["model", "openai/whisper-1"], ["file", new File([new Uint8Array([1, 2, 3])], "clip.mp3", { type: "audio/mpeg" })]],
  [["model", "openai/whisper-1"], ["temperature", "0.2"], ["prompt", "names"], ["response_format", "text"], ["file", new File([new Uint8Array([4])], "voice.OPUS", { type: "audio/ogg" })]],
  [["model", "openai/whisper-1"], ["file", new File([new Uint8Array([5])], "", { type: "" })]],
  [["model", "openai/whisper-1"], ["file", new File([new Uint8Array([6])], 'a"b\r\nc.wav', { type: "audio/wav" })]],
  [["model", "openai/whisper-1"], ["file", "not a file"]],
];
const translations = [];
for (const entries of translationForms) {
  const form = new FormData();
  for (const [key, value] of entries) form.append(key, value);
  captured = null;
  const response = await handleAudioTranslation({
    formData: form,
    credentials: { apiKey: "k" },
    resolvedProvider: { id: "openai", baseUrl: "http://upstream.test/v1/audio/translations", authType: "apikey", authHeader: "bearer", models: [] },
    resolvedModel: "whisper-1",
  });
  if (!captured) {
    translations.push({ entries: entries.map(([k, v]) => [k, typeof v === "string" ? v : null]), result: null, status: response.status, message: response.message });
    continue;
  }
  const contentType = captured.headers["Content-Type"];
  const boundary = contentType.split("boundary=")[1];
  const text = new TextDecoder("latin1").decode(captured.body);
  const parts = text
    .split(`--${boundary}`)
    .slice(1, -1)
    .map((part) => {
      const [head, ...rest] = part.slice(2, -2).split("\r\n\r\n");
      return { head: head.replace(/\r\n/g, "|"), body: Buffer.from(rest.join("\r\n\r\n"), "latin1").toString("base64") };
    });
  translations.push({
    entries: entries.map(([k, v]) => [k, typeof v === "string" ? v : { name: v.name, type: v.type }]),
    result: parts,
  });
}

const moderationBodies = [
  null,
  {},
  { input: null },
  { input: "" },
  { input: "  " },
  { input: [] },
  { input: ["x"] },
  { input: "hello" },
  { input: 0 },
  { input: false },
  { input: { text: "obj" } },
  { model: null, input: "hi" },
  { model: "", input: "hi" },
  { model: "omni-moderation-latest", input: "hi" },
  { model: " text-moderation-latest ", input: "hi" },
  { model: "mistral-moderation-latest", input: "hi" },
  { model: "openai/omni-moderation-latest", input: "hi" },
  { model: "mistral/mistral-moderation-2411", input: "hi" },
  { model: "openrouter/omni-moderation-latest", input: "hi" },
  { model: "unknown-model", input: "hi" },
  { model: "openai/../x", input: "hi" },
  { model: "openai/x?y", input: "hi" },
];
const moderations = [];
for (const body of moderationBodies) {
  const validation = validateBody(schemas.v1ModerationSchema, body);
  if (isValidationFailure(validation)) {
    moderations.push({ body, error: validation.error.message });
    continue;
  }
  const data = validation.data;
  if (!data.input) {
    moderations.push({ body, error: "input is required" });
    continue;
  }
  const model = data.model || "omni-moderation-latest";
  const parsed = parseModerationModel(model);
  if (!parsed.provider || !getModerationProvider(parsed.provider)) {
    moderations.push({ body, error: `No moderation provider found for model "${model}". Available: openai` });
    continue;
  }
  moderations.push({ body, provider: parsed.provider, model: parsed.model });
}

writeFileSync(out, JSON.stringify({ bodies, errors, translations, moderations }, null, 1) + "\n");
