// The server-owned tool loop (src/lib/skills/serverOwnedToolLoop.ts), its
// transcript and result budget (followUpTranscript.ts), the ownership
// classifier and escape-hatch formatter (interception.ts) and the canonical
// request identity (stableJson.ts), pinned for rust/red-routerd/src/tool_loop.rs.
//
// Each module is transpiled from source with its imports replaced by the
// other loaded modules or by stubs. The loop runs against scripted provider
// legs and tool executions; createErrorResult is recorded as its arguments.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const nodeRequire = createRequire(import.meta.url);
const ts = require("typescript");
const root = process.argv[2];
const out = process.argv[3];

const LIB = {};
const STUBS = `
const logger = () => ({ info() {}, debug() {}, warn() {}, error() {} });
const createHash = (...args) => nodeRequire("node:crypto").createHash(...args);
const createErrorResult = (status, message, retryAfterMs, code, type) => ({ status, message, code: code ?? null, type: type ?? null });
const projectSkillOutputForBoundary = (value) => value;
const skillExecutor = {};
const skillRegistry = {};
const builtinSkills = {};
const memoryBuiltinHandlers = {};
const MEMORY_BUILTIN_TOOL_NAMES = ["memory_save", "memory_update", "memory_search", "memory_delete"];
const detectProvider = () => "other";
const decodeSkillToolName = (name) => name;
const OMNIROUTE_WEB_SEARCH_FALLBACK_TOOL_NAME = "omniroute_web_search";
const OMNIROUTE_WEB_FETCH_FALLBACK_TOOL_NAME = "omniroute_web_fetch";
const sanitizeErrorMessage = (value) => String(value);
const runWithServerToolFence = async () => { throw new Error("not used"); };
`;

function load(relative, prelude = "") {
  let source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  new Function("exports", "Buffer", "nodeRequire", "LIB", `${STUBS}\n${prelude}\n${js}`)(exports, Buffer, nodeRequire, LIB);
  Object.assign(LIB, exports);
  return exports;
}

const stable = load("src/lib/skills/stableJson.ts");
const transcript = load("src/lib/skills/followUpTranscript.ts");
const interception = load("src/lib/skills/interception.ts");
const loop = load(
  "src/lib/skills/serverOwnedToolLoop.ts",
  "const { classifyServerOwnedCalls, extractToolCalls, formatEscapeHatchResponse, ServerOwnedExecutionError, buildFollowUpSourceBody, serializeBoundedToolResult, MAX_RESULT_BYTES_PER_TOOL, MAX_RESULT_BYTES_TOTAL } = LIB;"
);

const clean = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));
const attempt = (run) => {
  try {
    return { ok: clean(run()) };
  } catch (error) {
    return { error: error.message };
  }
};

// Bounded serialization.
const big = { text: "x".repeat(100) };
const emoji = { text: "😀😀😀😀😀😀😀😀😀😀" };
const serialize = [
  [{ a: 1 }, 100],
  [null, 10],
  [undefined, 10],
  ["plain", 7],
  [big, 60],
  [big, 40],
  [big, 33],
  [big, 10],
  [big, 0],
  [emoji, 50],
  [emoji, 49],
  [{ nested: [1, 2.5, true, null, { b: "é" }] }, 1000],
].map(([value, max]) => [value === undefined ? "__undefined__" : value, max, clean(transcript.serializeBoundedToolResult(value, max))]);

// Canonical JSON and the request identity.
const canonical = [
  { b: 1, a: [3, { d: null, c: "x" }] },
  { "é": 1, e: 2, "😀": 3, "￿": 4, Z: 5 },
  { n: -0, f: 1.5, i: 1e21, s: 1e-7, big: 12345678901234567890 },
  ["\u0000\u001f\n\"\\/"],
  { tools: [], messages: [{ role: "user", content: "hi" }], stream: false },
].map((value) => [value, stable.canonicalJson(value), stable.canonicalJsonSha256(value)]);
const identity = [
  ["key-a", "client-1", "skill-1", { messages: [] }],
  ["key-a", null, "skill-1", { messages: [], model: "m" }],
].map(([apiKeyId, stableClientRequestId, skillRequestId, postInjectionBody]) => [
  apiKeyId,
  stableClientRequestId,
  skillRequestId,
  postInjectionBody,
  stable.deriveToolRequestIdentity({ apiKeyId, stableClientRequestId, skillRequestId, postInjectionBody }),
]);

// Follow-up transcripts.
const openaiAnswer = (content, calls) => ({
  id: "chat-1",
  choices: [{ index: 0, message: { role: "assistant", content, tool_calls: calls }, finish_reason: "tool_calls" }],
});
const call = (id, name, args = "{}") => ({ id, type: "function", function: { name, arguments: args } });
const claudeAnswer = (content, stop = "tool_use") => ({ id: "msg-1", type: "message", role: "assistant", content, stop_reason: stop, stop_sequence: null });
const followUps = [
  {
    sourceBody: { model: "m", messages: [{ role: "user", content: "go" }], stream: true },
    previousResponse: openaiAnswer("thinking", [call("c1", "memory_save", '{"key":"k"}'), call("c2", "lint")]),
    toolCalls: [{ id: "c1", name: "memory_save", arguments: { key: "k" } }],
    results: [{ id: "c1", name: "memory_save", result: { success: true }, replayed: false }],
    sourceFormat: "openai",
  },
  {
    sourceBody: { messages: [{ role: "user", content: "go" }] },
    previousResponse: { choices: [{ message: { role: "assistant", content: null } }] },
    toolCalls: [{ id: "c1", name: "memory_search", arguments: { query: "q" } }],
    results: [{ id: "c1", name: "memory_search", result: { data: "x".repeat(50) }, replayed: false }],
    sourceFormat: "openai",
    maxResultBytes: 40,
  },
  {
    sourceBody: { messages: [{ role: "user", content: "go" }], system: "s" },
    previousResponse: claudeAnswer([
      { type: "thinking", thinking: "t", signature: "sig" },
      { type: "text", text: "before" },
      { type: "tool_use", id: "t1", name: "memory_save", input: { key: "k" } },
      { type: "text", text: "after" },
      { type: "redacted_thinking", data: "r" },
      { type: "tool_use", id: "t2", name: "client_tool", input: {} },
    ]),
    toolCalls: [{ id: "t1", name: "memory_save", arguments: { key: "k" } }],
    results: [{ id: "t1", name: "memory_save", result: { ok: 1 }, replayed: false }],
    sourceFormat: "claude",
    serializedResultTextById: new Map([["t1", "PRE-SERIALIZED"]]),
  },
  {
    sourceBody: { messages: [] },
    previousResponse: openaiAnswer(null, [call("c1", "a")]),
    toolCalls: [{ id: "c1", name: "a", arguments: {} }],
    results: [],
    sourceFormat: "openai",
  },
  {
    sourceBody: { messages: [] },
    previousResponse: openaiAnswer(null, [call("c1", "a"), call("c1", "a")]),
    toolCalls: [{ id: "c1", name: "a", arguments: {} }],
    results: [{ id: "c1", name: "a", result: 1, replayed: false }],
    sourceFormat: "openai",
  },
  {
    sourceBody: { messages: [] },
    previousResponse: openaiAnswer(null, [call("c1", "b")]),
    toolCalls: [{ id: "c1", name: "a", arguments: {} }],
    results: [{ id: "c1", name: "a", result: 1, replayed: false }],
    sourceFormat: "openai",
  },
  {
    sourceBody: { prompt: "x" },
    previousResponse: openaiAnswer(null, [call("c1", "a")]),
    toolCalls: [{ id: "c1", name: "a", arguments: {} }],
    results: [{ id: "c1", name: "a", result: 1, replayed: false }],
    sourceFormat: "openai",
  },
  {
    sourceBody: { messages: [] },
    previousResponse: claudeAnswer([{ type: "text", text: "no tools" }]),
    toolCalls: [{ id: "t1", name: "a", arguments: {} }],
    results: [{ id: "t1", name: "a", result: 1, replayed: false }],
    sourceFormat: "claude",
  },
].map((input) => {
  const shown = { ...input, serializedResultTextById: input.serializedResultTextById ? Object.fromEntries(input.serializedResultTextById) : null };
  return [clean(shown), attempt(() => transcript.buildFollowUpSourceBody(input))];
});

// Escape-hatch formatting.
const escapes = [
  [openaiAnswer("text", [call("c1", "memory_save"), call("c2", "lint")]), ["c1"], ["c2"], "openai"],
  [openaiAnswer(null, [call("c1", "memory_save")]), ["c1"], [], "openai"],
  [{ id: "resp-1", output: [{ type: "function_call", call_id: "c1", name: "memory_save", arguments: "{}" }] }, ["c1"], [], "openai"],
  [{ response: { id: "resp-1", output: [{ type: "function_call", call_id: "c1", name: "memory_save" }] } }, ["c1"], [], "openai"],
  [claudeAnswer([{ type: "text", text: "a" }, { type: "tool_use", id: "t1", name: "memory_save", input: {} }]), ["t1"], [], "claude"],
  [claudeAnswer([{ type: "tool_use", id: "t1", name: "memory_save", input: {} }, { type: "tool_use", id: "t2", name: "lint", input: {} }]), ["t1"], ["t2"], "claude"],
].map(([response, serverIds, clientIds, format]) => {
  const calls = interception.extractToolCalls(response, format);
  const server = calls.filter((c) => serverIds.includes(c.id));
  const client = calls.filter((c) => clientIds.includes(c.id));
  const results = server.map((c) => ({ id: c.id, name: c.name, result: { done: c.id }, replayed: false }));
  const serMap = new Map(server.map((c) => [c.id, `{"done":"${c.id}"}`]));
  return [response, serverIds, clientIds, format, clean(interception.formatEscapeHatchResponse(response, server, results, client, format, serMap))];
});

// The loop against scripted legs.
const usage = (prompt, completion, extra = {}) => ({ prompt_tokens: prompt, completion_tokens: completion, total_tokens: prompt + completion, ...extra });
const okLeg = (response, connectionId = "conn-1", legUsage = usage(1, 1), cost = 0.001) => ({
  kind: "ok",
  response,
  responseForMemoryExtraction: response,
  providerBody: {},
  providerRequest: {},
  usage: legUsage,
  connectionId,
  receipt: { computedCostUsd: cost },
});
const errorLeg = (status) => ({ kind: "error", result: { status, error: "upstream failed" }, receipt: { computedCostUsd: 0.002 }, usage: usage(2, 0) });
const finalText = openaiAnswer("all done", undefined);
const serverCall = openaiAnswer(null, [call("c1", "memory_search", '{"query":"q"}')]);
const context = { apiKeyId: "key-a", sessionId: "s", requestId: "r", builtinToolNames: ["memory_search", "memory_save"], injectedCustomSkillNames: ["omr_skill_x"], customSkillExecutionEnabled: true, executionFenceEnabled: true, requestIdentity: "id" };
const scenarios = [
  { name: "completed", format: "openai", initial: okLeg(finalText), legs: [], results: {} },
  { name: "client_tools", format: "openai", initial: okLeg(openaiAnswer(null, [call("c9", "read_file")])), legs: [], results: {} },
  { name: "mixed_tools", format: "openai", initial: okLeg(openaiAnswer("x", [call("c1", "memory_save"), call("c2", "read_file")])), legs: [], results: { c1: { saved: true } } },
  { name: "custom_skill_follow_up", format: "openai", initial: okLeg(openaiAnswer(null, [call("c1", "omr_skill_x")])), legs: [okLeg(finalText, "conn-1", usage(3, 4, { cached_tokens: 2 }), 0.01)], results: { c1: { out: 1 } } },
  { name: "custom_skill_disabled", format: "openai", initial: okLeg(openaiAnswer(null, [call("c1", "omr_skill_x")])), legs: [], results: {}, context: { customSkillExecutionEnabled: false } },
  { name: "follow_up_completed", format: "openai", initial: okLeg(serverCall), legs: [okLeg(finalText)], results: { c1: { found: [] } } },
  { name: "max_followups", format: "openai", initial: okLeg(serverCall), legs: [okLeg(serverCall), okLeg(serverCall), okLeg(serverCall)], results: { c1: { found: [] } } },
  { name: "tool_output_budget", format: "openai", initial: okLeg(serverCall), legs: [], results: { c1: { blob: "y".repeat(40000) } } },
  { name: "cumulative_budget", format: "openai", initial: okLeg(serverCall), legs: [okLeg(serverCall), okLeg(serverCall)], results: { c1: { blob: "z".repeat(30000) } } },
  { name: "provider_error", format: "openai", initial: okLeg(serverCall), legs: [errorLeg(502)], results: { c1: {} } },
  { name: "connection_mismatch", format: "openai", initial: okLeg(serverCall), legs: [okLeg(finalText, "conn-2")], results: { c1: {} } },
  { name: "execution_in_progress", format: "openai", initial: okLeg(serverCall), legs: [], results: {}, throws: ["Tool execution in progress", "TOOL_IN_PROGRESS", 409] },
  { name: "execution_error", format: "openai", initial: okLeg(serverCall), legs: [], results: {}, throws: ["Tool execution failed", "TOOL_EXECUTION_ERROR", 500] },
  { name: "execution_timeout", format: "openai", initial: okLeg(serverCall), legs: [], results: {}, throws: ["Tool execution timed out", "TOOL_EXECUTION_TIMEOUT", 504] },
  { name: "identity_conflict", format: "openai", initial: okLeg(serverCall), legs: [], results: {}, throws: ["Tool execution identity conflict", "IDENTITY_CONFLICT", 409] },
  { name: "deadline", format: "openai", initial: okLeg(serverCall), legs: [], results: { c1: {} }, deadlineAfterMs: 5000 },
  { name: "client_abort", format: "openai", initial: okLeg(serverCall), legs: [], results: {}, aborted: true },
  {
    name: "claude_follow_up",
    format: "claude",
    initial: okLeg(claudeAnswer([{ type: "text", text: "let me check" }, { type: "tool_use", id: "t1", name: "memory_search", input: { query: "q" } }])),
    legs: [okLeg(claudeAnswer([{ type: "text", text: "found nothing" }], "end_turn"), "conn-1", null, null)],
    results: { t1: { found: [] } },
  },
];
const loops = [];
for (const scenario of scenarios) {
  const followUpBodies = [];
  const executed = [];
  let legIndex = 0;
  const result = await loop.runServerOwnedToolLoop({
    initialLeg: scenario.initial,
    sourceBody: { model: "m", messages: [{ role: "user", content: "go" }], tools: [] },
    sourceFormat: scenario.format,
    skillsModelId: "m",
    executionContext: { ...context, ...(scenario.context ?? {}) },
    abortSignal: scenario.aborted ? { aborted: true } : undefined,
    deadlineAtMs: scenario.deadlineAfterMs ?? 1_000_000,
    now: () => 0,
    executeServerOwned: async (calls) => {
      executed.push(calls.map((c) => [c.id, c.name, c.arguments]));
      if (scenario.throws) throw new interception.ServerOwnedExecutionError(...scenario.throws);
      return calls.map((c) => ({ id: c.id, name: c.name, result: scenario.results[c.id] ?? null, replayed: false }));
    },
    resumeUpstream: async (body) => {
      followUpBodies.push(clean(body));
      return scenario.legs[legIndex++];
    },
  });
  loops.push({
    name: scenario.name,
    format: scenario.format,
    initial: clean(scenario.initial.response),
    initialUsage: clean(scenario.initial.usage),
    legs: scenario.legs.map((leg) => (leg.kind === "ok" ? { kind: "ok", response: leg.response, connectionId: leg.connectionId, usage: leg.usage, cost: leg.receipt.computedCostUsd } : { kind: "error", status: leg.result.status, usage: leg.usage, cost: leg.receipt.computedCostUsd })),
    results: scenario.results,
    throws: scenario.throws ?? null,
    context: scenario.context ?? null,
    deadlineAfterMs: scenario.deadlineAfterMs ?? null,
    aborted: scenario.aborted === true,
    out: {
      kind: result.kind,
      termination: result.termination,
      followUps: result.followUps,
      response: clean(result.response),
      error: clean(result.errorResult),
      usage: clean(result.cumulativeUsage),
      cost: result.totalCostUsd,
    },
    executed,
    followUpBodies,
  });
}

writeFileSync(out, JSON.stringify({ serialize, canonical, identity, followUps, escapes, loops }));
console.log(`serialize ${serialize.length}, followUps ${followUps.length}, escapes ${escapes.length}, loops ${loops.length}`);
