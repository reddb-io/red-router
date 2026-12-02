// Legacy `/v1/images/upscale` (`handleImageUpscale` with the `stability-upscale`
// and `topaz-upscale` formats), run end to end against scripted provider
// answers: each case records the requests the handler sent (method, URL,
// headers and the multipart fields, files as their type and base64 bytes)
// and the result it returned. The route's schema and source-image extraction
// are pinned beside it. Timers are shortened; nothing leaves the process.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";

const NAMED = {
  "xxhash-wasm": ["h64"],
  ws: ["WebSocket", "WebSocketServer"],
  undici: ["Agent", "buildConnector", "ProxyAgent"],
  socks: ["SocksClient"],
  yazl: ["ZipFile"],
  jose: ["SignJWT", "importPKCS8"],
  "next/server": ["NextResponse", "NextRequest"],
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

const realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (fn, _ms, ...args) => realSetTimeout(fn, 0, ...args);

let script = [];
let seen = [];
const recordBody = async (body) => {
  if (body === undefined || body === null) return null;
  if (body instanceof FormData) {
    const fields = [];
    for (const [name, value] of body.entries()) {
      if (typeof value === "string") fields.push([name, value]);
      else fields.push([name, { type: value.type, base64: Buffer.from(await value.arrayBuffer()).toString("base64") }]);
    }
    return { form: fields };
  }
  return String(body);
};
const mockFetch = async (url, init = {}) => {
  const headers = {};
  for (const [name, value] of Object.entries(init.headers ?? {})) headers[name.toLowerCase()] = value;
  seen.push({ method: init.method ?? "GET", url: String(url), headers, body: await recordBody(init.body) });
  const next = script.shift();
  if (!next || next.throw) throw new TypeError("fetch failed");
  const payload = next.base64 !== undefined ? Buffer.from(next.base64, "base64") : typeof next.body === "string" ? next.body : JSON.stringify(next.body);
  return new Response(next.status === 202 || next.status === 204 ? (next.status === 204 ? null : payload) : payload, {
    status: next.status ?? 200,
    headers: next.type === null ? {} : { "content-type": next.type ?? "application/json" },
  });
};

globalThis.__oracleFetch = mockFetch;
globalThis.fetch = mockFetch;
const remote = await import(`${root}src/shared/network/remoteImageFetch.ts`);
remote.setPinnedFetchTestOverride(mockFetch);
const { handleImageUpscale } = await import(`${root}open-sse/handlers/imageUpscale.ts`);
const { extractUpscaleSourceImage } = await import(`${root}open-sse/handlers/imageUpscale/shared.ts`);
const { v1ImageUpscaleSchema } = await import(`${root}src/shared/validation/schemas.ts`);
const { validateBody } = await import(`${root}src/shared/validation/helpers.ts`);
const { parseUpscaleModel } = await import(`${root}open-sse/config/upscaleRegistry.ts`);

// Small images whose headers carry dimensions.
const png = (width, height) => {
  const buffer = Buffer.alloc(33);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(buffer, 0);
  buffer.writeUInt32BE(13, 8);
  buffer.write("IHDR", 12, "ascii");
  buffer.writeUInt32BE(width, 16);
  buffer.writeUInt32BE(height, 20);
  return buffer;
};
const gif = Buffer.from([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x40, 0x01, 0xf0, 0x00, 0, 0]);
const jpeg = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x01, 0x2c, 0x01, 0x90, 0x03, 0x00, 0x00]);
const bmp = (() => {
  const buffer = Buffer.alloc(30);
  buffer.write("BM", 0, "ascii");
  buffer.writeInt32LE(120, 18);
  buffer.writeInt32LE(-80, 22);
  return buffer;
})();
const webp = (chunk) => {
  const buffer = Buffer.alloc(32);
  buffer.write("RIFF", 0, "ascii");
  buffer.write("WEBP", 8, "ascii");
  buffer.write(chunk, 12, "ascii");
  if (chunk === "VP8 ") {
    buffer.writeUInt16LE(640, 26);
    buffer.writeUInt16LE(480, 28);
  } else if (chunk === "VP8L") {
    buffer.writeUInt32LE((99 << 14) | 199, 21);
  } else {
    buffer.writeUIntLE(299, 24, 3);
    buffer.writeUIntLE(149, 27, 3);
  }
  return buffer;
};
const dataUrl = (buffer, mime = "image/png") => `data:${mime};base64,${buffer.toString("base64")}`;
const PNG = dataUrl(png(100, 50));
const IMAGE_B64 = Buffer.from("upscaled").toString("base64");

const ok = (body) => ({ body });
const status = (code, body) => ({ status: code, body });
const bytes = (buffer, type) => ({ base64: buffer.toString("base64"), type });

const cases = [
  // Stability: fast (sync, no prompt), conservative (prompt, creativity), creative (async job).
  ["stability-ai/fast", { image: PNG }, [ok({ image: IMAGE_B64, seed: 7, finish_reason: "SUCCESS" })]],
  ["stability-ai/fast", { image_url: PNG, output_format: "JPG", response_format: "b64_json", negative_prompt: " blur ", seed: 0, style_preset: " anime " }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/fast", { image: PNG, format: "webp", seed: "  ", prompt: "  " }, [ok({ image: IMAGE_B64, seed: null })]],
  ["stability-ai/conservative", { image: PNG, prompt: " a cat ", creativity: 50 }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/conservative", { image: PNG, prompt: "a cat", creativity: 0.9 }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/conservative", { image: PNG, prompt: "a cat", creativity_percent: "30%" }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/conservative", { image: PNG, prompt: "a cat", creativityPercent: "abc" }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/conservative", { image: PNG, prompt: "a cat", creativity: -5 }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/conservative", { image: PNG, prompt: "a cat", creativity: 150 }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/conservative", { image: PNG, prompt: "a cat", creativity: 0.1 }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/conservative", { image: PNG }, []],
  ["stability-ai/creative", { image: PNG, prompt: "a cat", creativity: 1 }, [ok({ id: "job-1" }), status(202, { status: "in-progress" }), status(500, "busy"), status(429, "slow"), ok({ image: IMAGE_B64, seed: 42, finish_reason: "SUCCESS" })]],
  ["stability-ai/creative", { image: PNG, prompt: "a cat" }, [ok({ id: "job/2" }), status(400, "bad job")]],
  ["stability-ai/creative", { image: PNG, prompt: "a cat" }, [ok({ id: "job-3" }), ok("not json")]],
  ["stability-ai/creative", { image: PNG, prompt: "a cat" }, [ok({ id: "" , image: IMAGE_B64 })]],
  ["stability-ai/creative", { image: PNG, prompt: "a cat" }, [ok({ id: "job-4" }), { throw: true }]],
  ["stability-ai/fast", { image: PNG }, [ok({ finish_reason: "content_filtered", image: IMAGE_B64 })]],
  ["stability-ai/fast", { image: PNG }, [ok({ seed: 1 })]],
  ["stability-ai/fast", { image: PNG }, [ok("")]],
  ["stability-ai/fast", { image: PNG }, [status(403, { errors: ["no credits"] })]],
  ["stability-ai/fast", { image: PNG }, [status(500, "")]],
  ["stability-ai/fast", { image: PNG }, [{ throw: true }]],
  // Sources: a raw base64 string, a JSON image object, a message part, provider options.
  ["stability-ai/fast", { image: gif.toString("base64") }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/fast", { images: [null, "  ", { b64_json: jpeg.toString("base64") }] }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/fast", { messages: [{ role: "user", content: [{ type: "text", text: "x" }, { type: "image_url", image_url: { url: dataUrl(bmp, "image/bmp") } }] }] }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/fast", { provider_options: { reference_image: { image_url: { url: "data:text/plain;charset=utf-8;base64,QUJD" } } } }, [ok({ image: IMAGE_B64 })]],
  ["stability-ai/fast", { image: "data:image/png;base64,  " }, []],
  ["stability-ai/fast", { image: "https://93.184.216.34/cat.png" }, [bytes(png(10, 10), "image/png; charset=binary"), ok({ image: IMAGE_B64 })]],
  ["stability-ai/fast", { image: "https://93.184.216.34/cat" }, [bytes(jpeg, "application/octet-stream"), ok({ image: IMAGE_B64 })]],
  ["stability-ai/fast", { image: "https://93.184.216.34/missing.png" }, [status(404, "nope")]],
  ["stability-ai/fast", { image: "https://93.184.216.34/empty.png" }, [{ body: "", type: "image/png" }]],
  // Topaz: the output size from the source dimensions and the factor.
  ["topaz/topaz-enhance", { image: PNG }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, factor: 4, output_format: "webp", response_format: "b64_json" }, [bytes(Buffer.from("out"), "image/webp; q=1")]],
  ["topaz/topaz-enhance", { image: PNG, scale: "3x" }, [bytes(png(1, 1), "text/plain")]],
  ["topaz/topaz-enhance", { image: PNG, upscale_factor: 8 }, [bytes(Buffer.from("out"), null)]],
  ["topaz/topaz-enhance", { image: PNG, upscaleFactor: "x" }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, factor: 0, upsampler_factor: 4 }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(png(12000, 3000)), factor: 4 }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, size: "800 x 600" }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, output_size: "20000×10" }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, size: "0x10" }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, size: 800 }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(Buffer.from("not an image"), "image/png") }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(gif, "image/gif") }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(jpeg, "image/jpeg") }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(bmp, "image/bmp") }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(webp("VP8 "), "image/webp") }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(webp("VP8L"), "image/webp") }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: dataUrl(webp("VP8X"), "image/webp") }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, topaz_model: " Standard V2 ", sharpen: 0.456, denoise: "30%", fix_compression: "x", face_enhancement: "yes", creativity: 40, face_enhancement_strength: 2 }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, sharpen: "", denoise: -1, face_enhancement: false, face_enhancement_creativity: 0.5 }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG, face_enhancement: 1, face_enhancement_creativity: "0.25" }, [bytes(Buffer.from("out"), "image/png")]],
  ["topaz/topaz-enhance", { image: PNG }, [{ body: "", type: "image/png" }]],
  ["topaz/topaz-enhance", { image: PNG }, [status(422, "bad size")]],
  ["topaz/topaz-enhance", { image: PNG }, [status(401, "")]],
  ["topaz/topaz-enhance", { image: PNG }, [{ throw: true }]],
];

const handlers = [];
for (const [model, body, answers] of cases) {
  script = answers.map((answer) => ({ ...answer }));
  seen = [];
  const result = await handleImageUpscale({ body: { model, ...body }, credentials: { apiKey: "secret" } });
  if (result.success) result.data.created = "now";
  const responses = answers.map((answer) => answer.throw ? { throw: true } : { status: answer.status ?? 200, type: answer.type === null ? null : (answer.type ?? "application/json"), ...(answer.base64 !== undefined ? { base64: answer.base64 } : { text: typeof answer.body === "string" ? answer.body : JSON.stringify(answer.body) }) });
  handlers.push({ model, body, responses, requests: seen, result });
}

const schema = [
  {},
  { model: "" },
  { model: "  " },
  { model: " topaz/topaz-enhance " },
  { model: 5 },
  { model: "x".repeat(201) },
  { model: "a/b", prompt: "" },
  { model: "a/b", prompt: "  " },
  { model: "a/b", prompt: 3 },
  { model: "a/b", prompt: null },
  { model: "a/b", factor: "4" },
  { model: "a/b", factor: true },
  { model: "a/b", factor: null },
  { model: "a/b", creativity: [] },
  { model: "a/b", response_format: "url" },
  { model: "a/b", response_format: "png" },
  { model: "a/b", response_format: null },
  { model: "a/b", extra: { any: 1 } },
].map((body) => {
  const validation = validateBody(v1ImageUpscaleSchema, body);
  return { body, valid: validation.success, data: validation.success ? validation.data : null };
});

const sources = [
  {},
  { image: "null" },
  { image: " undefined " },
  { image: 5 },
  { image_url: " https://cdn.example/a.png " },
  { imageUrl: { url: "  " }, input_image: "x" },
  { image: { image_url: "u1" } },
  { image: { image_url: { url: "u2" } } },
  { image: { base64: "QUJD" } },
  { images: [[], ["", ["deep"]]] },
  { reference_image: "late", image: "early" },
  { provider_options: { image: "opt" }, imageUrls: [] },
  { provider_options: [], promptImage: "p" },
  { messages: [{ content: [{ type: "image", image: "m1" }] }] },
  { messages: [{ content: [{ type: "image", url: "m2" }] }] },
  { messages: [null, { content: "text" }, { content: [{ type: "input_image", image_url: "m3" }] }] },
].map((body) => ({ body, source: extractUpscaleSourceImage(body) }));

const models = ["stability-ai/fast", "topaz/topaz-enhance", "firefly/topaz", "topaz", "fast", "creative", "unknown/x", "stability-ai/", "stability-ai/../x", "a?b"].map((model) => ({ model, parsed: parseUpscaleModel(model) }));

writeFileSync(out, `${JSON.stringify({ handlers, schema, sources, models }, null, 1)}\n`);
