// Routing explainability (open-sse/services/routing/events.ts and
// quality.ts: the event ring buffer, createRoutingEvent, outcomeFromStatus,
// the operational quality tracker and classifyQuality), pinned for
// rust/red-routerd/src/routing_events.rs.
//
// quality.ts imports the bounded map, whose logger needs pino, so both
// modules are transpiled from source; the map is replaced by a recency-ordered
// Map (the 4096-pair cap is never reached here).
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const ts = require("typescript");
const root = process.argv[2];

const STUBS = `
const boundedMap = () => {
  const inner = new Map();
  return {
    get(key) { const value = inner.get(key); if (value !== undefined) { inner.delete(key); inner.set(key, value); } return value; },
    set(key, value) { inner.delete(key); inner.set(key, value); },
    clear() { inner.clear(); },
    [Symbol.iterator]() { return inner[Symbol.iterator](); },
  };
};
`;

function load(relative) {
  let source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  new Function("exports", `${STUBS}\n${js}`)(exports);
  return exports;
}

const NOW = Date.UTC(2026, 11, 1, 12, 0, 0);
Date.now = () => NOW;

const events = load("open-sse/services/routing/events.ts");
const quality = load("open-sse/services/routing/quality.ts");

const statuses = [null, 200, 201, 204, 400, 401, 408, 429, 500, 502, 504];
const outcomes = statuses.map((status) => ({ status, outcome: events.outcomeFromStatus(status) }));

const created = [
  { requestId: "r1", provider: "", model: "", latencyMs: -5, outcome: "success" },
  { requestId: "r2", provider: "openai", model: "gpt", strategy: null, latencyMs: 0, outcome: "error", ts: 5 },
  {
    requestId: "r3", provider: "openai", model: "gpt", strategy: "auto", latencyMs: 12.5, ttftMs: 3, itlMs: 1,
    inputTokens: 4, outputTokens: 5, cost: 0.1, retries: 2, fallbackUsed: true, outcome: "timeout",
    status: 504, finishReason: "stop", connectionId: "c1", ts: 9,
  },
].map((input) => ({ input, event: events.createRoutingEvent(input) }));

const ring = [];
for (const capacity of [1, 3, 5]) {
  for (const count of [0, 2, 3, 7]) {
    const store = new events.MemoryRoutingEventStore(capacity);
    for (let i = 0; i < count; i += 1) store.record({ requestId: `e${i}` });
    for (const limit of [1, 2, 10]) {
      ring.push({ capacity, count, limit, ids: store.recent(limit).map((e) => e.requestId) });
    }
  }
}

const scenarios = {
  single_success: [{ provider: "p", model: "m", outcome: "success", status: 200, latencyMs: 1200, ts: NOW - 1000 }],
  mixed: [
    { provider: "p", model: "m", outcome: "success", status: 200, latencyMs: 800, ttftMs: 120, ts: NOW - 9000 },
    { provider: "p", model: "m", outcome: "rate_limited", status: 429, latencyMs: 100, ts: NOW - 8000 },
    { provider: "p", model: "m", outcome: "error", status: 500, latencyMs: 300, ts: NOW - 7000 },
    { provider: "p", model: "m", outcome: "success", status: 200, latencyMs: 2000, ttftMs: 400, finishReason: "length", ts: NOW - 6000 },
    { provider: "p", model: "m", outcome: "success", status: 200, latencyMs: 900, outputTokens: 0, ts: NOW - 5000 },
    { provider: "p", model: "m", outcome: "malformed", status: 502, latencyMs: 50, ts: NOW - 4000 },
    { provider: "p", model: "m", outcome: "stream_interrupted", status: 200, latencyMs: 5000, ttftMs: -1, ts: NOW - 3000 },
    { provider: "q", model: "m/sub", outcome: "success", status: 200, latencyMs: -3, ts: NOW - 2000 },
    { provider: "", model: "", outcome: "timeout", status: 504, latencyMs: 30000, ts: NOW - 500 },
  ],
  many_successes: Array.from({ length: 60 }, (_, i) => ({
    provider: "fast", model: "m", outcome: "success", status: 200, latencyMs: 400 + (i % 7) * 10, ttftMs: 50 + i, ts: NOW - 60000 + i * 1000,
  })),
  many_failures: Array.from({ length: 30 }, (_, i) => ({
    provider: "slow", model: "m", outcome: i % 3 === 0 ? "success" : "error", status: i % 3 === 0 ? 200 : 503, latencyMs: 65000, ts: NOW - 90000 + i * 1000,
  })),
  rate_limited_status_only: [
    { provider: "r", model: "m", outcome: "error", status: 429, latencyMs: 10, ts: NOW - 100 },
    { provider: "r", model: "m", outcome: "success", status: 200, latencyMs: 10 },
  ],
};

const quality_cases = [];
for (const [name, sequence] of Object.entries(scenarios)) {
  quality.resetQualityTracker();
  for (const event of sequence) quality.recordQualityEvent(event);
  const snapshot = quality.getQualitySnapshot(200).map((q) => ({ ...q, classification: quality.classifyQuality(q) }));
  quality_cases.push({ name, events: sequence, snapshot, limited: quality.getQualitySnapshot(1).map((q) => `${q.provider}/${q.model}`) });
}

writeFileSync(
  process.argv[3],
  `${JSON.stringify({ now: NOW, outcomes, created, ring, quality: quality_cases }, null, 1)}\n`,
);
