// Run the original hosted-tool handlers and validation without loading other
// providers or their databases. HTTP, client version and call logging are local.
import { readFileSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { join } from "node:path";
import { runInNewContext } from "node:vm";

const [, , root, output] = process.argv;
function take(path, first, after) {
  const source = readFileSync(join(root, path), "utf8");
  const start = source.indexOf(first);
  const end = source.indexOf(after, start);
  if (start < 0 || end < 0) throw new Error("Legacy function moved in " + path);
  return stripTypeScriptTypes(source.slice(start, end).replace(/^export /gm, ""));
}

let calls;
let replies;
const api = runInNewContext(
  [
    take("open-sse/executors/codex/tools.ts", "export function isCodexFreePlan", "type JsonRecord"),
    take("src/lib/images/imageRouteModel.ts", "export const MAX_CODEX_IMAGE_EDIT_BYTES", "/** Parse a"),
    take("open-sse/handlers/imageGeneration.ts", "export function extractImageGenerationCalls", "async function fetchImageEndpoint"),
    "({handleCodexImageGeneration, handleCodexImageEdit, validateCodexImageEditReferences})",
  ].join("\n"),
  {
    Buffer,
    fetch: async (_, init) => {
      calls.push(JSON.parse(init.body));
      const text = replies.shift();
      if (!text) throw new Error("Unexpected fetch");
      return { ok: true, text: async () => text };
    },
    getCodexClientVersion: () => "fixture",
    getCodexUserAgent: () => "fixture",
    saveCallLog: async () => {},
    stringifyImageErrorForLog: String,
  }
);

const complete = (result, revised_prompt) => "data: " + JSON.stringify({
  type: "response.output_item.done",
  item: { type: "image_generation_call", result, revised_prompt },
}) + "\n\n";
const first = "event: response.output_item.done\n" + complete("YWJj", "fox") + "data: [DONE]\n\n";
const second = "data: invalid\n\ndata: {\"type\":\"response.image_generation_call.partial_image\"}\n\n" +
  complete("ZGVm", "") + complete("Z2hp") + "data: [DONE]\n\n";
const png = ["image/png", "89504e470d0a1a0a"];
const jpeg = ["image/jpeg", "ffd8ff"];
const webp = ["image/webp", "524946460000000057454250"];

const cases = [];
for (const [options, images, frames, free] of [
  [{}, [], [first]],
  [{ n: 2, quality: " HD ", size: " 1024x1536 ", response_format: "url", style: "vivid" }, [], [first, second]],
  [{ quality: "standard", n: -3 }, [], [second]],
  [{ n: 5, response_format: "url" }, [png], [first]],
  [{ size: "auto" }, [jpeg, webp, png], [second]],
  [{}, [], ["data: {\"type\":\"response.completed\"}\n\ndata: [DONE]\n\n"]],
  [{}, [], [], true],
  [{}, [png, ["image/jpeg", "8950"]], []],
  [{}, [["image/gif", "1234"]], []],
  [{}, Array(9).fill(png), []],
]) {
  const model = "gpt-5.6-sol";
  const body = { model: "codex/" + model, prompt: "red fox", ...options };
  const referenceImages = images.map(([mime, hex]) => ({ mime, bytes: Buffer.from(hex, "hex") }));
  const invalid = api.validateCodexImageEditReferences(referenceImages);
  calls = [];
  replies = [...frames];
  const handler = images.length ? api.handleCodexImageEdit : api.handleCodexImageGeneration;
  const result = invalid
    ? { success: false, status: 400, error: invalid }
    : await handler({
        model, provider: "codex", providerConfig: { baseUrl: "https://example.invalid" },
        body, referenceImages, log: null,
        credentials: { accessToken: "fixture", providerSpecificData: { workspacePlanType: free ? "free" : "plus" } },
      });
  if (result.success) delete result.data.created;
  if (images.length) body.images = referenceImages.map(({ mime, bytes }) => "data:" + mime + ";base64," + bytes.toString("base64"));
  cases.push({ body, frames, calls, free: Boolean(free), result });
}
writeFileSync(output, JSON.stringify(cases, null, 2) + "\n");
