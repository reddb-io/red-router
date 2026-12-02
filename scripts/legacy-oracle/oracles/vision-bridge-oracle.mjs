// Vision bridge: src/lib/guardrails/visionBridgeHelpers.ts (extractImageParts,
// replaceImageParts, composeVisionPrompt, isClaudeWireFormatModel and the
// private describe-answer parsing), src/shared/constants/visionBridgeDefaults.ts
// (isVisionBridgeForcedModel) and src/lib/guardrails/modalityBridge/bridgeCache.ts
// (bridgeCacheKey), pinned for rust/red-routerd/src/vision_bridge.rs.
//
// The helpers module imports undici, which legacy-deps does not carry, so the
// script runs a copy whose undici import is replaced by the global fetch and
// whose private parsers are exported.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = process.argv[2].replace(/\/$/, "");
const rootPath = fileURLToPath(root);
const here = dirname(fileURLToPath(import.meta.url));
const copy = join(here, "..", ".cache", "vision-bridge-helpers-copy.ts");
mkdirSync(dirname(copy), { recursive: true });
const helpersSource = readFileSync(join(rootPath, "src/lib/guardrails/visionBridgeHelpers.ts"), "utf8")
  .replace('import { fetch as undiciFetch } from "undici";', () => "const undiciFetch = globalThis.fetch;")
  .replace('import { fetchRemoteImage } from "@/shared/network/remoteImageFetch";', () => "const fetchRemoteImage = undefined;")
  .replace('import { normalizeDataUri } from "@omniroute/open-sse/utils/imageNormalize";', () => "const normalizeDataUri = (v) => v;")
  .replace('import { resolveSelfLoopBearer } from "@/shared/middleware/chatBodyAdmission";', () => "const resolveSelfLoopBearer = () => null;")
  .replace('"@omniroute/open-sse/config/providers"', () => '"@omniroute/open-sse/config/providers/index.ts"')
  .replace(/import \{[^}]*\} from "\.\/visionBridgeRouter";/, () => "const getBestVisionModel = undefined, getFallbackModels = undefined, recordLatency = undefined;");
writeFileSync(
  copy,
  `${helpersSource}\nexport { parseSseVisionBody, extractOpenAICompatibleContent, unwrapVisionSummary };\n`
);
const helpers = await import(pathToFileURL(copy).href);
const defaults = await import(`${root}/src/shared/constants/visionBridgeDefaults.ts`);
const cache = await import(`${root}/src/lib/guardrails/modalityBridge/bridgeCache.ts`);
const { REGISTRY } = await import(`${root}/open-sse/config/providers/index.ts`);

const clean = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));
const attempt = (fn) => {
  try {
    return { ok: clean(fn()) };
  } catch (error) {
    return { error: error instanceof Error ? error.message : String(error) };
  }
};

const png = "iVBORw0KGgo=";
const bodies = [
  { messages: [{ role: "user", content: "plain text" }] },
  {
    messages: [
      { role: "system", content: "sys" },
      {
        role: "user",
        content: [
          { type: "text", text: "what is this?" },
          { type: "image_url", image_url: { url: "https://example.com/a.png", detail: "low" } },
          { type: "image_url", image_url: "data:image/jpeg;base64,abc" },
          { type: "image_url", image_url: { url: "" } },
        ],
      },
    ],
  },
  {
    input: [
      {
        role: "user",
        content: [
          { type: "input_text", text: "describe" },
          { type: "input_image", image_url: "https://example.com/b.png" },
          { type: "input_image", image_url: { url: `data:image/png;base64,${png}` } },
        ],
      },
    ],
  },
  {
    messages: [
      {
        role: "user",
        content: [
          { type: "image", source: { type: "base64", media_type: "image/webp", data: png } },
          { type: "image", source: { type: "base64", data: png } },
          { type: "image", source: { type: "url", url: "https://example.com/c.gif" } },
          { type: "image", source: { type: "url", url: "" } },
          { type: "text", text: "data:image/png;base64,inline" },
        ],
      },
    ],
  },
  {
    messages: [
      {
        role: "user",
        content: [
          {
            type: "tool_result",
            tool_use_id: "t1",
            content: [
              { type: "text", text: "screenshot" },
              { type: "image", source: { type: "base64", media_type: "image/png", data: png } },
              { nested: { deeper: { type: "image_url", image_url: { url: "https://example.com/n.png" } } } },
            ],
          },
          { type: "image_url", image_url: { url: "https://example.com/top.png" } },
        ],
      },
      { role: "assistant", content: [{ type: "text", text: "ok" }] },
      {
        role: "user",
        content: [
          { type: "input_audio", input_audio: { data: "AAAA", format: "wav" } },
          { type: "audio_url", audio_url: { url: "https://example.com/a.mp3" } },
          { type: "image", source: { type: "file", file_id: "f" } },
          { type: "input_video", video_url: "https://example.com/v.mp4" },
          { image_url: "https://example.com/indicator.png" },
          "data:image/png;base64,bare",
        ],
      },
    ],
  },
  { messages: [], input: [{ role: "user", content: [{ type: "input_image", image_url: "https://x/y.png" }] }] },
  { input: "just text" },
];

const descriptionSets = [[], ["[Image 1]: one"], ["[Image 1]: one", null, "[Image 3]: three"], ["a", "b", "c", "d", "e", "f"]];

const extract = bodies.map((body) => ({
  body,
  messages: attempt(() => helpers.extractImageParts(body.messages ?? body.input)),
  replaced: descriptionSets.map((descriptions) => attempt(() => helpers.replaceImageParts(body, descriptions))),
}));

const prompts = [
  ["Base prompt.", undefined, true],
  ["Base prompt.", "   ", true],
  ["Base prompt.", "What color is the car?", true],
  ["Base prompt.", "What color is the car?", false],
  ["Base prompt.", `  ${"x".repeat(499)}é  `, true],
  ["Base prompt.", "y".repeat(501), true],
  ["Base prompt.", "😀".repeat(260), true],
].map(([base, text, taskAware]) => ({
  base,
  text: text ?? null,
  taskAware,
  out: helpers.composeVisionPrompt(base, text, taskAware),
}));

const models = [
  "",
  "kimi-k2.6",
  "opencode-go/kimi-k2.6",
  " OPENCODE-GO/GLM-5 ",
  "other/deepseek-v4-flash",
  "a/b/qwen3.6-plus",
  "opencode-zen/glm-5",
  "tokenrouter/deepseek-v4-pro",
  "openai/gpt-4o",
].map((model) => ({ model, forced: defaults.isVisionBridgeForcedModel(model) }));

const claudeWire = Object.entries(REGISTRY)
  .filter(([, entry]) => entry.format === "claude")
  .map(([id]) => id.toLowerCase())
  .sort();
const claudeWireModels = ["zai/glm-5", "ZAI/glm", "minimax/m2", " anthropic /x", "openai/gpt-4o", "zai", "", "claude/sonnet"].map(
  (model) => ({ model, claude: helpers.isClaudeWireFormatModel(model) })
);

const cacheKeys = [
  ["https://example.com/a.png", "Describe.", "openai/gpt-4o-mini", undefined],
  ["data:image/png;base64,abc", "Ünïcode prompt ✓", "m", {}],
  ["ref", "p", "m", { kind: "audio-transcript", version: "v2" }],
  ["ref", "p", "m", { analysisMode: "focused", frameCount: 8, maxVideos: 1, contactSheet: true, focusStartSeconds: null, focusEndSeconds: 1.5, strategy: "uniform", transcript: "t", dedupThreshold: 0.92 }],
].map(([ref, prompt, model, options]) => ({ ref, prompt, model, options: options ?? null, key: cache.bridgeCacheKey(ref, prompt, model, options) }));

const answers = [
  "",
  "   ",
  '{"choices":[{"message":{"content":"  A cat.  "}}]}',
  '{"choices":[{"message":{"content":null,"reasoning_content":" thinking "}}]}',
  '{"choices":[{"message":{"content":"","reasoning":" r "}}]}',
  '{"choices":[{"message":{"content":""}}]}',
  '{"error":{"message":"bad key"}}',
  '{"error":{"code":1}}',
  '{"summary":{"choices":[{"message":{"content":"wrapped"}}]}}',
  "[1,2]",
  "null",
  '"text"',
  'data: {"choices":[{"delta":{"content":"Hel"}}]}\n\ndata: {"choices":[{"delta":{"content":"lo"}}]}\n\ndata: [DONE]',
  'data: {"choices":[{"delta":{"reasoning_content":"why "}}]}\r\ndata: {"choices":[{"delta":{"reasoning":"because"}}]}',
  'data: {"choices":[{"delta":{}}]}',
  'data: {"error":"boom"}',
  'data: {"error":{"message":"upstream down"}}',
  'data: {"error":{"type":"x"}}',
  'data: {"error":7}',
  'data: not json\ndata: {"content":[{"type":"text","text":"anthropic "},{"text":"text"}]}',
  'data: {"summary":{"choices":[{"message":{"content":"env"}}]}}',
  'data: {"choices":[{"message":{"content":"full","reasoning":"r"}}]}',
  "event: ping\nnothing here",
  'data: {"content":[{"text":"a"}],"choices":[{"delta":{"content":"b"}}]}',
].map((raw) => ({
  raw,
  parsed: attempt(() => helpers.parseSseVisionBody(raw)),
  // readVisionResponseBody: response.json() first, then the text/SSE parse.
  extracted: attempt(() => {
    let parsed;
    try {
      parsed = helpers.unwrapVisionSummary(JSON.parse(raw));
    } catch {
      parsed = helpers.parseSseVisionBody(raw);
      if (parsed === null) throw new Error("Vision API returned empty or invalid response");
    }
    return helpers.extractOpenAICompatibleContent(parsed);
  }),
}));

writeFileSync(
  process.argv[3],
  `${JSON.stringify({ extract, prompts, models, claudeWire, claudeWireModels, cacheKeys, answers }, null, 1)}\n`
);
