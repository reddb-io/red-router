// A2A (src/app/a2a/route.ts message normalization and the A2A 1.0 reshaping,
// src/lib/a2a/taskManager.ts transitions and history retention,
// src/lib/a2a/streaming.ts SSE frames and src/lib/a2a/skills/smartRouting.ts),
// pinned for rust/red-routerd/src/a2a.rs.
//
// The modules import Next.js, the db layer and the event bus, so each one is
// transpiled from source with its imports dropped and the names it uses
// stubbed. The smart-routing skill runs against a stubbed fetch and a fixed
// clock.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const ts = require("typescript");
const root = process.argv[2];

const FIXED = Date.parse("2026-03-04T05:06:07.890Z");
class FixedDate extends Date {
  constructor(...args) {
    if (args.length === 0) super(FIXED);
    else super(...args);
  }
  static now() {
    return FIXED;
  }
}

const STUBS = `
const logger = () => ({ info() {}, debug() {}, warn() {}, error() {} });
const emit = () => {};
const upsertA2ATask = () => {};
const appendA2ATaskEvent = () => {};
const purgeA2AHistory = () => 0;
const resolveOmniRouteBaseUrl = () => "http://gateway.test";
`;

function load(relative, extra = "", scope = {}) {
  let source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  // Drop every import statement (single or multi-line).
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  const names = Object.keys(scope);
  new Function("exports", "process", ...names, `${STUBS}\n${js}\n${extra}`)(
    exports,
    { env: scope.__env ?? {} },
    ...names.map((name) => scope[name])
  );
  return exports;
}

const clean = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));

const route = load(
  "src/app/a2a/route.ts",
  "exports.toMessageArray = toMessageArray; exports.buildV1Task = buildV1Task; exports.toV1State = toV1State; exports.V1_METHOD_ALIASES = V1_METHOD_ALIASES;"
);
const manager = load(
  "src/lib/a2a/taskManager.ts",
  "exports.VALID_TRANSITIONS = VALID_TRANSITIONS;"
);
const streaming = load("src/lib/a2a/streaming.ts");

const messageCases = [
  null,
  "hello",
  42,
  [],
  [null, 1, "x", []],
  [{ role: "user", content: "hi" }],
  [{ content: "no role" }, { role: "  ", content: "blank role" }, { role: "system", content: "" }],
  [{ role: "assistant", content: "a" }, { role: "user", content: 5 }, { role: 7, content: "b" }],
  [{ role: " user ", content: "  spaced  " }],
  {},
  { content: "plain" },
  { role: "agent", content: "   " },
  { role: "agent", content: "   ", parts: ["one", { text: "two" }, { content: "three" }, { kind: "x" }, null, [], "  "] },
  { parts: [{ text: "a", content: "b" }, { content: 1, text: "c" }] },
  { parts: ["", "   "] },
  { parts: "not-an-array" },
  { role: "", content: "x" },
  [{ role: "user", content: "café ✓" }],
].map((raw) => [raw, clean(route.toMessageArray(raw))]);

const v1Cases = [
  [{ id: "t1", state: "completed" }, { artifacts: [{ type: "text", content: "hello" }] }, "ctx-1"],
  [{ id: "t2", state: "failed" }, { artifacts: [{ content: "a" }, { content: "" }, { content: 3 }, null, { content: "b" }] }, undefined],
  [{ id: "t3", state: "TASK_STATE_WORKING" }, { artifacts: "nope" }, ""],
  [{ id: "t4", state: "cancelled" }, {}, 12],
  [{ id: "t5", state: "submitted" }, { artifacts: [] }, "ctx"],
].map(([task, result, context]) => [task, result, context ?? null, clean(route.buildV1Task(task, result, context))]);

const states = ["submitted", "working", "completed", "failed", "cancelled", "TASK_STATE_COMPLETED", "weird"].map(
  (state) => [state, route.toV1State(state)]
);

const retention = [undefined, "", "abc", "0", "-3", "7", "12.9", "45days"].map((raw) => {
  const loaded = load("src/lib/a2a/taskManager.ts", "", {
    __env: raw === undefined ? {} : { OMNIROUTE_A2A_HISTORY_RETENTION_DAYS: raw },
  });
  return [raw ?? null, loaded.historyRetentionDays()];
});

const frames = {
  chunk: streaming.createChunkEvent("task-1", "partial ✓ text"),
  completion: streaming.createCompletionEvent("task-1", { cost: 0.5, nested: { a: [1, 2] } }),
  failure: streaming.createFailureEvent("task-1", "boom \"quoted\""),
};

async function smartRouting(raw, metadata, messages) {
  const skill = load("src/lib/a2a/skills/smartRouting.ts", "", {
    Date: FixedDate,
    fetch: async (url, options) => {
      sent.push({ url, body: JSON.parse(options.body) });
      if (raw === "fail") {
        return { ok: false, status: 502, text: async () => "upstream down", json: async () => ({}) };
      }
      return { ok: true, status: 200, json: async () => raw };
    },
  });
  const sent = [];
  try {
    const result = await skill.executeSmartRouting({ input: { skill: "smart-routing", messages, metadata } });
    return { sent, result: clean(result) };
  } catch (error) {
    return { sent, error: error.message };
  }
}

const userOnly = [{ role: "user", content: "route me" }];
const smart = [];
for (const [raw, metadata] of [
  [{ model: "gpt-x", choices: [{ message: { content: "answer" } }], usage: { prompt_tokens: 1234 } }, undefined],
  [{ choices: [{ message: { content: "" } }], provider: "openai", cost: 0.123456, usage: { prompt_tokens: 0 } }, { model: "m1" }],
  [{ choices: [], cost: 2, fallbacksTriggered: true }, { model: "m2", budget: 1.5 }],
  [{ choices: [{ message: { content: "ok" } }], cost: 0.25 }, { budget: 0.5, combo: "c1" }],
  [{}, { budget: 0 }],
  [{ provider: "", model: "", cost: 0, usage: { prompt_tokens: 3333333 } }, { model: "auto" }],
  ["fail", { model: "m3" }],
]) {
  smart.push([raw, metadata ?? null, await smartRouting(raw, metadata, userOnly)]);
}

writeFileSync(
  process.argv[3],
  `${JSON.stringify(
    {
      messages: messageCases,
      v1_tasks: v1Cases,
      v1_states: states,
      v1_method_aliases: route.V1_METHOD_ALIASES,
      transitions: manager.VALID_TRANSITIONS,
      retention,
      frames,
      heartbeat_prefix: streaming.createHeartbeat("task-1").slice(0, 12),
      smart_routing: smart,
    },
    null,
    2
  )}\n`
);
