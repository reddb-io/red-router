// Legacy /v1/videos request shaping: the async create schema of
// `createXaiAsyncVideo` (`createSchema`) with the body it forwards to xAI, the
// sync route's `v1ImageGenerationSchema`, `parseVideoModel` and the xAI create
// payload of `handleXaiVideoGeneration` (`buildXaiVideoPayload`).
import { readFileSync, writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const { z } = await import("zod");
const ts = (await import("typescript")).default;
const { fileURLToPath } = await import("node:url");
const read = (relative) => readFileSync(fileURLToPath(`${root}${relative}`), "utf8").replace(/\r\n/g, "\n");
const transpile = (code) => ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
const functionSource = (source, name) => {
  const start = source.search(new RegExp(`(export )?(async )?function ${name}\\(`));
  if (start < 0) throw new Error(`missing ${name}`);
  const end = source.indexOf("\n}\n", start);
  return source.slice(start, end + 2).replace(/^export /, "");
};

// The async route's schema, taken from its source text.
const asyncSource = read("src/app/api/v1/_shared/xaiAsyncVideo.ts");
const schemaStart = asyncSource.indexOf("const createSchema = z");
const schemaEnd = asyncSource.indexOf(".passthrough();", schemaStart) + ".passthrough();".length;
const createSchema = new Function("z", `${transpile(asyncSource.slice(schemaStart, schemaEnd))}\nreturn createSchema;`)(z);

const asyncBodies = [
  `{"prompt":"a cat"}`,
  `{"model":"grok-imagine-video","prompt":"a cat"}`,
  `{ "model" : "grok-imagine-video", "prompt":"spaced"   }`,
  `{"model":"xai/grok-imagine-video","prompt":"a cat","duration":5}`,
  `{"prompt":"a cat","extra":{"b":1,"a":2},"model":"xai/grok-imagine-video","duration":6}`,
  `{"extra":true,"prompt":"p","resolution":"720p","aspect_ratio":"16:9","image":"data:x"}`,
  `{"video_id":"vid_1","prompt":"extend"}`,
  `{"video_id":"","prompt":"x"}`,
  `{"model":"other","prompt":"x"}`,
  `{"model":null,"prompt":"x"}`,
  `{"prompt":5}`,
  `{"duration":0}`,
  `{"duration":-1}`,
  `{"duration":"5"}`,
  `{"duration":2.5}`,
  `{"aspect_ratio":"${"x".repeat(32)}"}`,
  `{"aspect_ratio":"${"x".repeat(33)}"}`,
  `{"resolution":7}`,
  `{"image":null}`,
  `{}`,
  `[]`,
  `null`,
  `"text"`,
  `{"prompt":"caf\\u00e9 \\ud83d\\ude00"}`,
];
const asyncCases = asyncBodies.map((raw) => {
  const parsed = createSchema.safeParse(JSON.parse(raw));
  if (!parsed.success) return { raw, valid: false };
  const forward =
    parsed.data.model === "grok-imagine-video"
      ? raw
      : JSON.stringify({ ...parsed.data, model: "grok-imagine-video" });
  return { raw, valid: true, forward, video_id: parsed.data.video_id ?? null };
});

// The sync route: v1ImageGenerationSchema, then parseVideoModel and the xAI payload.
const schemas = await import(`${root}src/shared/validation/schemas/apiV1.ts`);
const { parseVideoModel, VIDEO_PROVIDERS } = await import(`${root}open-sse/config/videoRegistry.ts`);
const xaiSource = read("open-sse/handlers/videoGeneration/xaiGrokImagineHandler.ts");
const buildXaiVideoPayload = new Function(
  `${transpile(functionSource(xaiSource, "buildXaiVideoPayload"))}\nreturn buildXaiVideoPayload;`
)();
const syncBodies = [
  null,
  [],
  {},
  { model: "" },
  { model: "  " },
  { model: 5 },
  { model: "xai/grok-imagine-video" },
  { model: "xai/grok-imagine-video", prompt: "" },
  { model: "xai/grok-imagine-video", prompt: "   " },
  { model: "xai/grok-imagine-video", prompt: 5 },
  { model: "  xai/grok-imagine-video ", prompt: "  a red fox  " },
  { model: "grok-imagine-video", prompt: "bare" },
  { model: "xai/grok-imagine-video", prompt: "p", duration: 5, aspect_ratio: "16:9", resolution: "720p", image: "https://x/y.png", seed: 1 },
  { model: "xai/grok-imagine-video", prompt: "p", duration: "7" },
  { model: "xai/grok-imagine-video", prompt: "p", duration: "abc" },
  { model: "xai/grok-imagine-video", prompt: "p", duration: null, aspect_ratio: 3, image: 4 },
  { model: "xai/grok-imagine-video", prompt: "p", duration: true },
  { model: "openai/sora-2", prompt: "p" },
  { model: "unknown/model", prompt: "p" },
  { model: "nothing", prompt: "p" },
];
const syncCases = syncBodies.map((body) => {
  const validation = schemas.v1ImageGenerationSchema.safeParse(body);
  if (!validation.success) return { body, error: "Invalid request" };
  const data = validation.data;
  const { provider, model } = parseVideoModel(data.model);
  const result = { body, model: data.model, provider, routed: model };
  if (provider === "xai") {
    const prompt = typeof data.prompt === "string" ? data.prompt : String(data.prompt ?? "");
    result.payload = JSON.stringify(buildXaiVideoPayload(model, prompt, data));
  }
  return result;
});

// The registry prefixes the sync route resolves (`parseModelFromRegistry`).
const registry = Object.entries(VIDEO_PROVIDERS).map(([id, config]) => [id, config.alias ?? null]);

writeFileSync(out, JSON.stringify({ async: asyncCases, sync: syncCases, registry }, null, 1) + "\n");
