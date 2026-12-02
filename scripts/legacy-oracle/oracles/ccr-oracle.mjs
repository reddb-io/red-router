// CCR (open-sse/services/compression/engines/ccr/{index,ccrQuery,protocolInstruction}.ts),
// pinned for rust/red-routerd/src/compression_ccr.rs.
//
// Each scenario replays a sequence of store, retrieve and engine operations against a
// fresh store, so the retrieval feedback (the ramp and the skip cliff), the LRU and the
// budgets are pinned as well as single calls. The modules import the db layer and the
// stats helper, so each one is transpiled from source with its imports replaced by
// stubs: the durable tier is off (the daemon keeps the store in memory) and `safe-regex`
// is not installed, so grep cases only use patterns it accepts.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const ts = require("typescript");
const crypto = require("node:crypto");
const root = process.argv[2];
const out = process.argv[3];

const NOW = 1_700_000_000_000;
Date.now = () => NOW;

function transpile(relative) {
  let source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  return ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
}

const env = { NODE_ENV: "test", COMPRESSION_CCR_DURABLE_STORE: "false" };
const protocol = {};
new Function("exports", transpile("open-sse/services/compression/engines/ccr/protocolInstruction.ts"))(protocol);
const query = {};
new Function("exports", "safeRegex", transpile("open-sse/services/compression/engines/ccr/ccrQuery.ts"))(
  query,
  () => true
);

function freshEngine() {
  const engine = {};
  new Function(
    "exports",
    "crypto",
    "process",
    "queryBlock",
    "callerSupportsCcrRetrieve",
    "injectCcrProtocolInstruction",
    "createCompressionStats",
    "deleteAllCcrBlocks",
    "deleteCcrBlockRow",
    "loadCcrBlock",
    "persistCcrBlock",
    "touchCcrBlock",
    transpile("open-sse/services/compression/engines/ccr/index.ts")
  )(
    engine,
    crypto,
    { env },
    query.queryBlock,
    protocol.callerSupportsCcrRetrieve,
    protocol.injectCcrProtocolInstruction,
    (_before, _after, _engine, _techniques, rules) => ({ rulesApplied: rules }),
    () => {},
    () => {},
    () => null,
    () => {},
    () => {}
  );
  return engine;
}

const tools = [{ type: "function", function: { name: "omniroute_ccr_retrieve" } }];
const big = (seed, n) => Array.from({ length: n }, (_, i) => `${seed} line ${i} with some filler text`).join("\n");
const longA = big("alpha", 40);
const longB = big("beta", 30);
const longC = "z".repeat(650);

function run(ops) {
  const engine = freshEngine();
  return ops.map((op) => {
    switch (op.op) {
      case "apply": {
        const result = engine.ccrEngine.apply(op.body, { stepConfig: op.config ?? {}, principalId: op.principal });
        return { body: result.body, compressed: result.compressed, rules: result.stats?.rulesApplied ?? null };
      }
      case "store": {
        const text = op.textRepeat ? op.textRepeat[0].repeat(op.textRepeat[1]) : op.text;
        const result = engine.tryStoreBlock(text, op.principal, op.options ?? {});
        return result;
      }
      case "retrieve":
        return engine.handleCcrRetrieve(op.args, op.principal);
      case "inspect":
        return engine.inspectCcrBlock(op.hash, op.principal, op.now);
      case "list":
        return engine.listCcrBlocks(op.principal, op.options ?? {});
      case "delete":
        return engine.deleteCcrBlock(op.hash, op.principal);
      case "stats":
        return engine.getCcrStoreStats(op.principal, op.now);
      default:
        throw new Error(op.op);
    }
  });
}

const hashOf = (text) => crypto.createHash("sha256").update(text).digest("hex").slice(0, 24);

const scenarios = [];
const add = (name, ops) => scenarios.push({ name, ops, results: run(ops) });

add("no tools leave the body alone", [
  { op: "apply", body: { messages: [{ role: "user", content: longA }] }, principal: "k1" },
]);
add("namespaced tool names are accepted, near misses are not", [
  { op: "apply", body: { tools: [{ name: "mcp__docker__omniroute__omniroute_ccr_retrieve" }], messages: [{ role: "user", content: longA }] }, principal: "k1" },
  { op: "apply", body: { tools: [{ name: "omniroute_ccr_retrieve_v2" }], messages: [{ role: "user", content: longB }] }, principal: "k1" },
  { op: "apply", body: { tools: [{ function: { name: "x.omniroute_ccr_retrieve" } }], messages: [{ role: "user", content: longB }] }, principal: "k1" },
]);
add("system, tool and tool_result messages are never replaced", [
  {
    op: "apply",
    body: {
      tools,
      messages: [
        { role: "system", content: longA },
        { role: "tool", content: longA, tool_call_id: "c1" },
        { role: "user", content: [{ type: "tool_result", tool_use_id: "t", content: longA }] },
        { role: "user", content: [{ type: "text", text: "short" }, { type: "text", text: longB }, { type: "image_url", image_url: { url: "x" } }] },
        { role: "assistant", content: longC },
        { role: "user", content: "tiny" },
      ],
    },
    principal: "k1",
  },
]);
add("min chars, disabled step and the existing protocol note", [
  { op: "apply", body: { tools, messages: [{ role: "user", content: longB }] }, config: { minChars: 5000 }, principal: "k1" },
  { op: "apply", body: { tools, messages: [{ role: "user", content: longB }] }, config: { enabled: false }, principal: "k1" },
  { op: "apply", body: { tools, messages: [{ role: "system", content: "[CCR protocol] already" }, { role: "user", content: longB }] }, config: { minChars: 100 }, principal: "k1" },
  { op: "apply", body: { tools, messages: [] }, principal: "k1" },
  { op: "apply", body: { tools, messages: [{ role: "user", content: "é".repeat(700) + "\u{1F600}".repeat(10) }] }, principal: "k2" },
]);
add("retrievals ramp the minimum and then stop compression", [
  { op: "apply", body: { tools, messages: [{ role: "user", content: longA }] }, config: { minChars: 600, retrievalRampFactor: 2 }, principal: "k1" },
  { op: "retrieve", args: { hash: hashOf(longA) }, principal: "k1" },
  { op: "apply", body: { tools, messages: [{ role: "user", content: longA }] }, config: { minChars: 600, retrievalRampFactor: 2 }, principal: "k1" },
  { op: "apply", body: { tools, messages: [{ role: "user", content: longA }] }, config: { minChars: 600, retrievalRampFactor: 1 }, principal: "k1" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "head", n: 2 }, principal: "k1" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "stats" }, principal: "k1" },
  { op: "apply", body: { tools, messages: [{ role: "user", content: longA }] }, config: { minChars: 600, retrievalRampFactor: 1 }, principal: "k1" },
  { op: "apply", body: { tools, messages: [{ role: "user", content: longA }] }, config: { minChars: 600, retrievalRampFactor: 2 }, principal: "k2" },
  { op: "retrieve", args: { hash: hashOf(longA) }, principal: "k3" },
  { op: "retrieve", args: { hash: hashOf(longA) } },
  { op: "retrieve", args: {} , principal: "k1" },
]);
add("query modes", [
  { op: "store", text: longA, principal: "q", options: { source: "mcp", contentType: "  text/x-log  ", ttlSeconds: 120 } },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "tail", n: 3 }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "tail", n: 500 }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "head" }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "lines", start: 3, end: 5 }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "lines", start: 39, end: 90 }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "lines", start: 5, end: 3 }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "lines", start: 0, end: 3 }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "grep", pattern: "line 1\\d" }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "grep", pattern: "filler", unique: true }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "grep", pattern: "" }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "grep", pattern: "(" }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "grep", pattern: "^alpha line [0-3]$|line 7 " }, principal: "q" },
  { op: "retrieve", args: { hash: hashOf(longA), mode: "full" }, principal: "q" },
  { op: "inspect", hash: hashOf(longA), principal: "q" },
  { op: "inspect", hash: hashOf(longA), principal: "q", now: NOW + 121_000 },
  { op: "retrieve", args: { hash: hashOf(longA) }, principal: "q" },
]);
add("store, list, delete and stats", [
  { op: "store", text: "one", principal: "s" },
  { op: "store", text: "two\nlines", principal: "s", options: { ttlSeconds: 5 } },
  { op: "store", text: "three", principal: "s", options: { ttlSeconds: 99999999 } },
  { op: "store", text: "other", principal: "t" },
  { op: "store", text: "one", principal: "s", options: { now: NOW + 10 } },
  { op: "list", principal: "s" },
  { op: "list", principal: "s", options: { offset: 1, limit: 1 } },
  { op: "list", principal: "s", options: { offset: 5, limit: 500 } },
  { op: "delete", hash: hashOf("three"), principal: "t" },
  { op: "delete", hash: hashOf("three"), principal: "s" },
  { op: "stats", principal: "s" },
  { op: "stats", principal: "s", now: NOW + 3_600_000 },
  { op: "stats" },
  { op: "store", textRepeat: ["x", 2 * 1024 * 1024 + 1], principal: "s" },
  { op: "stats", principal: "s" },
]);

writeFileSync(out, JSON.stringify({ now: NOW, scenarios }));
