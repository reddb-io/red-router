// Legacy UC video on the uc-direct REST path (`handleUcVideoGeneration` with a
// `uai_` key, `open-sse/handlers/videoGeneration/providers/ucVideo.ts`), run
// against scripted answers through its injected fetch and sleep: each case
// records the requests the handler sent and the result it returned.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";

const NAMED = {
  "xxhash-wasm": ["h64"],
  ws: ["WebSocket", "WebSocketServer"],
  undici: ["Agent", "buildConnector", "ProxyAgent", "fetch"],
  socks: ["SocksClient"],
  yazl: ["ZipFile"],
  jose: ["SignJWT", "importPKCS8"],
  "next/server": ["NextResponse", "NextRequest"],
};
const inert = (specifier) =>
  `data:text/javascript,const inert = new Proxy(function () {}, { get: (_, key) => (key === "then" ? undefined : inert), apply: () => inert, construct: () => inert }); export default inert; ${(NAMED[specifier] ?? []).map((name) => `export const ${name} = inert;`).join(" ")}`;
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "undici") return { url: inert(specifier), shortCircuit: true };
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
const { handleUcVideoGeneration } = await import(
  `${root}open-sse/handlers/videoGeneration/providers/ucVideo.ts`
);

const STATUS = "https://api.uncensored.com/api/v1/videos/generations/job-1";
const scenarios = [
  { name: "complete at once", body: { prompt: "a cat" }, answers: [{ status: 200, body: { data: [{ url: "https://cdn/v.mp4" }], id: "r-1", status: "completed" } }] },
  { name: "every field", body: { prompt: "  a dog  ", size: " 720x1280 ", aspect_ratio: "9:16", resolution: " 720p ", duration: "5", image_url: " https://img/x.png " }, model: "uc/i2v-turbo", answers: [{ status: 200, body: { video_url: "https://cdn/w.mp4" } }] },
  { name: "blank fields", body: { prompt: "p", size: "  ", aspect_ratio: 3, duration: "abc", image: "  ", media: "data:image/png;base64,QUJD" }, model: "uc-direct/t2v-turbo", answers: [{ status: 200, body: { video: { url: "https://cdn/x.mp4" } } }] },
  { name: "duration null", body: { prompt: "p", duration: null }, answers: [{ status: 200, body: { output: "https://cdn/o.mp4" } }] },
  { name: "duration number", body: { prompt: "p", duration: 8 }, model: "", answers: [{ status: 200, body: { url: "https://cdn/u.mp4", request_id: "rq" } }] },
  { name: "polls to completion", body: { prompt: "p", poll_interval_ms: 1, timeout_ms: 1e9 }, answers: [
    { status: 200, body: { status: "queued", status_url: STATUS, job_id: "job-1" } },
    { status: 200, body: { status: "processing" } },
    { status: 200, body: { status: "succeeded", data: [{ url: "https://cdn/p.mp4" }] } },
  ] },
  { name: "complete status without url", body: { prompt: "p", poll_interval_ms: 1, timeout_ms: 1e9 }, answers: [
    { status: 200, body: { status: "pending", status_url: STATUS } },
    { status: 200, body: { status: "DONE" } },
    { status: 200, body: { status: "done", url: "https://cdn/late.mp4" } },
  ] },
  { name: "poll fails", body: { prompt: "p", poll_interval_ms: 1, timeout_ms: 1e9 }, answers: [
    { status: 200, body: { status: "pending", status_url: STATUS } },
    { status: 200, body: { status: "Failed" } },
  ] },
  { name: "poll http error", body: { prompt: "p", poll_interval_ms: 1, timeout_ms: 1e9 }, answers: [
    { status: 200, body: { status: "pending", status_url: STATUS } },
    { status: 429, body: "slow" },
  ] },
  { name: "poll non json", body: { prompt: "p", poll_interval_ms: 1, timeout_ms: 1e9 }, answers: [
    { status: 200, body: { status: "pending", status_url: STATUS } },
    { status: 200, text: "<html>" },
  ] },
  { name: "poll transport", body: { prompt: "p", poll_interval_ms: 1, timeout_ms: 1e9 }, answers: [
    { status: 200, body: { status: "pending", status_url: STATUS } },
    { throw: true },
  ] },
  { name: "times out", body: { prompt: "p", timeout_ms: 0 }, answers: [
    { status: 200, body: { status: "pending", status_url: STATUS } },
    { status: 200, body: { status: "pending" } },
  ] },
  { name: "callback only", body: { prompt: "p" }, answers: [{ status: 200, body: { request_id: "cb-1" } }] },
  { name: "callback with status", body: { prompt: "p" }, answers: [{ status: 200, body: { id: "cb-2", status: "queued" } }] },
  { name: "nothing to follow", body: { prompt: "p" }, answers: [{ status: 200, body: { status: "queued" } }] },
  { name: "submit failed status", body: { prompt: "p" }, answers: [{ status: 200, body: { status: "cancelled" } }] },
  { name: "submit 402", body: { prompt: "p" }, answers: [{ status: 402, text: "insufficient funds" }] },
  { name: "submit 500 empty", body: { prompt: "p" }, answers: [{ status: 500, text: "" }] },
  { name: "submit long error", body: { prompt: "p" }, answers: [{ status: 403, text: "y".repeat(700) }] },
  { name: "submit non json", body: { prompt: "p" }, answers: [{ status: 200, text: "nope" }] },
  { name: "submit transport", body: { prompt: "p" }, answers: [{ throw: true }] },
  { name: "array answer", body: { prompt: "p" }, answers: [{ status: 200, body: [1] }] },
  { name: "no prompt", body: { prompt: "  " }, answers: [] },
];

const cases = [];
for (const scenario of scenarios) {
  const script = [...scenario.answers];
  const sent = [];
  const fetchImpl = async (url, init = {}) => {
    sent.push({ method: init.method ?? "GET", url: String(url), headers: init.headers ?? {}, body: init.body ?? null });
    const next = script.shift();
    if (!next || next.throw) throw new TypeError("fetch failed");
    const text = next.text !== undefined ? next.text : typeof next.body === "string" ? next.body : JSON.stringify(next.body);
    return new Response(text, { status: next.status });
  };
  const result = await handleUcVideoGeneration({
    model: scenario.model ?? "uc/t2v-standard",
    body: scenario.body,
    credentials: { apiKey: " uai_sk_live_secret " },
    fetchImpl,
    sleepImpl: async () => {},
  });
  if (result.success) {
    for (const item of result.data.data) delete item.created;
    result.data.created = "<now>";
  }
  cases.push({ name: scenario.name, model: scenario.model ?? "uc/t2v-standard", body: scenario.body, answers: scenario.answers, sent, result });
}

writeFileSync(out, `${JSON.stringify({ cases }, null, 1)}\n`);
