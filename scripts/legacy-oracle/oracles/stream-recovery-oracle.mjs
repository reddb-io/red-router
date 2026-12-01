// Legacy streamRecovery.ts helpers (scanOpenAiSseText, makeContinuationBody,
// trimContinuationOverlap) and throughputWatchdog.ts (ThroughputWatchdog with an
// injected clock), evaluated from their sources: the constants import becomes
// the STREAM_RECOVERY values and the feature-flag import a stub returning false
// (the tool-call order fix flag is off by default). argv[2] is the legacy
// open-sse/services directory, argv[3] the output file.
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dir = join(tmpdir(), "red-router-oracle", "stream-recovery");
mkdirSync(dir, { recursive: true });
copyFileSync(join(process.argv[2], "throughputWatchdog.ts"), join(dir, "throughputWatchdog.ts"));
const source = readFileSync(join(process.argv[2], "streamRecovery.ts"), "utf8")
  .replace(
    'import { STREAM_RECOVERY } from "../config/constants.ts";',
    "const STREAM_RECOVERY = { HOLDBACK_MS: 750, BUFFER_MAX_BYTES: 65536, EARLY_RETRY_MAX: 4, EMPTY_TURN_RETRY_MAX: 4, MIN_CONTINUATION_OVERLAP_CHARS: 8 };"
  )
  .replace(
    'import { isFeatureFlagEnabled } from "@/shared/utils/featureFlags";',
    "const isFeatureFlagEnabled = (_name: string) => false;"
  );
if (/from "(\.\.\/|@\/)/.test(source)) throw new Error("an import was not replaced");
writeFileSync(join(dir, "streamRecovery.ts"), source);
const recovery = await import(pathToFileURL(join(dir, "streamRecovery.ts")).href);
const watchdogModule = await import(pathToFileURL(join(dir, "throughputWatchdog.ts")).href);

const chat = (delta, finish) =>
  `data: ${JSON.stringify({ choices: [{ index: 0, delta, ...(finish === undefined ? {} : { finish_reason: finish }) }] })}\n\n`;
const responses = (event) => `data: ${JSON.stringify(event)}\n\n`;
const scans = [
  "",
  chat({ content: "Hello " }) + chat({ content: "world" }),
  chat({ content: "done" }, "stop") + "data: [DONE]\n\n",
  chat({ reasoning_content: "thinking" }) + chat({ content: "" }, "stop"),
  chat({ tool_calls: [{ index: 0, function: { name: "f", arguments: "{" } }] }),
  chat({ tool_calls: [{ index: 0, function: { arguments: "}" } }] }, "tool_calls"),
  chat({ content: "x" }, "length"),
  chat({ content: "x" }, null),
  "data: [DONE]\n\n",
  "event: message_start\ndata: {\"type\":\"message_start\"}\n\n",
  "data: not json\n\n  data: {\"choices\":[{\"delta\":{\"content\":\"indented\"}}]}\n\n",
  responses({ type: "response.output_text.delta", delta: "resp " }) +
    responses({ type: "response.reasoning_summary_text.delta", delta: "why" }) +
    responses({ type: "response.output_text.done", text: "ignored" }),
  responses({ type: "response.output_item.added", item: { type: "function_call" } }) +
    responses({ type: "response.function_call_arguments.delta", delta: "{" }),
  responses({ type: "response.function_call_arguments.done" }),
  responses({ type: "response.output_item.done", item: { type: "function_call" } }),
  responses({ type: "response.output_item.added", item: { type: "message" } }),
  responses({ type: "response.output_text.delta", delta: "" }),
  responses({ type: "response.completed", response: {} }),
  responses({ type: "response.incomplete" }) + responses({ type: "response.failed" }),
  responses({ type: "unknown.event" }),
  chat({ content: "a" }) + responses({ type: "response.output_text.delta", delta: "b" }),
  'data: {"choices":[{"delta":null,"finish_reason":"stop"}]}\n\n',
  'data: {"choices":[{"delta":{"content":5,"tool_calls":[]}}]}\n\n',
];
const scan = scans.map((sse) => [sse, recovery.scanOpenAiSseText(sse)]);

const bodies = [
  [{ model: "m", messages: [{ role: "user", content: "hi" }], stream: false }, "partial"],
  [{ model: "m", messages: [{ role: "user", content: "hi" }] }, ""],
  [{ model: "m", input: [{ type: "message", role: "user", content: "hi" }] }, "so far"],
  [{ model: "m", input: [{ type: "message", role: "user", content: "hi" }] }, ""],
  [{ model: "m", messages: [], input: [{ role: "user", content: "x" }] }, "y"],
  [{ model: "m", messages: [{ role: "user", content: "a" }], input: [{ role: "user" }] }, "z"],
  [{ model: "m", messages: [] }, "x"],
  [{ model: "m", prompt: "p" }, "x"],
  [null, "x"],
];
const continuation = bodies.map(([body, text]) => [body, text, recovery.makeContinuationBody(body, text)]);

const overlaps = [
  ["", "abc"],
  ["abc", ""],
  ["Hello world", "world and more"],
  ["Hello world", "Hello world again"],
  ["the cat sat", "sat on the mat"],
  ["aaaa", "aaab"],
  ["prefix ünïcode", "ünïcode tail"],
  ["x".repeat(600), "x".repeat(600) + "y"],
  ["no overlap", "completely different"],
];
const overlap = overlaps.map(([emitted, cont]) => [emitted, cont, recovery.trimContinuationOverlap(emitted, cont)]);

// Watchdog runs: each step is [elapsed ms, chunk]; the output is the decision per step.
const runs = [
  {
    options: { enabled: true, warmupMs: 100, windowMs: 1000, minUsefulBytesPerSecond: 4, minUsefulBytes: 1 },
    steps: [
      [0, chat({ content: "hi" })],
      [500, ": ping\n\n"],
      [1200, ": ping\n\n"],
      [1300, chat({ content: "a long enough useful answer" })],
      [2500, ": ping\n\n"],
    ],
  },
  {
    options: { enabled: true, warmupMs: 0, windowMs: 1000, minUsefulBytesPerSecond: 100, minUsefulBytes: 1 },
    steps: [
      [0, chat({ reasoning_content: "thinking" })],
      [1500, ": ping\n\n"],
      [1600, chat({ content: "x" })],
      [3000, "event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"r\"}\n\n"],
      [4500, responses({ type: "response.output_text.delta", delta: "y" })],
    ],
  },
  {
    options: { enabled: true, warmupMs: 0, windowMs: 1000, minUsefulBytesPerSecond: 1, minUsefulBytes: 50 },
    steps: [
      [0, chat({ content: "tiny" })],
      [1100, chat({ content: "tiny" })],
      [2200, "data: {\"choi"],
      [2300, "ces\":[{\"delta\":{\"content\":\"split\"}}]}\r\n\r\n"],
      [3400, "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"tool_use\"}}\n\n"],
      [4500, "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"anthropic text\"}}\n\n"],
    ],
  },
  {
    options: { enabled: false },
    steps: [[0, chat({ content: "x" })], [999999, ": ping\n\n"]],
  },
];
const watchdog = runs.map(({ options, steps }) => {
  let now = 0;
  const instance = new watchdogModule.ThroughputWatchdog({ ...options, now: () => now });
  const decisions = steps.map(([at, chunk]) => {
    now = at;
    return instance.observe(new TextEncoder().encode(chunk));
  });
  return { options, steps, decisions };
});

writeFileSync(process.argv[3], JSON.stringify({ scan, continuation, overlap, watchdog }));
console.log("ok", scan.length, continuation.length, overlap.length, watchdog.length);
