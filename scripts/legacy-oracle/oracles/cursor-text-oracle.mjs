// Legacy Cursor answer-text helpers: the Composer DeepSeek-format inline
// tool-call parser (open-sse/utils/composerToolCalls.ts), the history-dialect
// narration scrubber and tool-call recovery (utils/kimiToolCallNarration.ts)
// and the assistant-history scrub of flattenMessages
// (utils/cursorAgentProtobuf/messageHistory.ts). Generated tool call ids are
// random in the legacy and are replaced by "<random>".
//
// The modules are copied with their relative layout and run with Node's type
// stripping. argv[2] is the legacy open-sse directory, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.argv[2];
const read = (path) => readFileSync(join(root, path), "utf8");
const dir = join(tmpdir(), "red-router-oracle", "cursor-text");
const copy = (path, text = read(path)) => {
  mkdirSync(dirname(join(dir, path)), { recursive: true });
  writeFileSync(join(dir, path), text);
  return pathToFileURL(join(dir, path)).href;
};
const narrationUrl = copy("utils/kimiToolCallNarration.ts");
const composerUrl = copy("utils/composerToolCalls.ts");
const historyUrl = copy("utils/cursorAgentProtobuf/messageHistory.ts");

const narration = await import(narrationUrl);
const composer = await import(composerUrl);
const { flattenMessages } = await import(historyUrl);

const generated = (id) => /^call_[0-9a-z]+$/.test(id) && !id.startsWith("call_given");
const call = (tc, keepId) => ({
  id: keepId ? tc.id : "<random>",
  name: tc.function.name,
  arguments: tc.function.arguments,
});

// ── Narration scrubber ──
const texts = [
  "",
  "Hello world",
  "Let me check.\nAssistant called tool get_weather (call_given1) with arguments: {\"city\":\"Paris\"}<|close|>call<|sep|> done",
  "Answer\nTool result (call_1): sunny\nMore text",
  "User: <tool_result>secret</tool_result>\nAfter",
  "User: hello there",
  "Assistant called tool x (unknown) with arguments: {\"a\":{\"b\":\"}\"}} tail",
  "Assistant called tool bad (call_given2) with arguments: {broken",
  "Prefix User:",
  "Use the tool: Assistant called",
  "Assistant called tool name (call(2)) with arguments: {\"q\":\"x\\\"y\"}   argument <|sep|> name <|close|>Rest",
  "line1\nAssistant called tool\nnot a call\n",
  "<tool_result>dangling",
  "Café ☕ Assistant called tool t (call_given3) with arguments: {\"ü\":1}\nnext",
  "Tool result (x)",
  "User:   <tool_res",
  "Assistant called tool go (call_given4) with arguments: {} tools",
  "Assistant called tool a.b:c-d (call_given5) with arguments: {\"x\":[1,{\"y\":2}]} call <|close|>tools<|sep|>\n\nAfter all",
  "x User:\n<tool_result>\nr\n</tool_result>\nUser: plain",
  "Assistant called tool (call_given6) with arguments: {\"n\":1} after",
  "Assistant called tool p (call_given7) with arguments: {\"n\":1} arg",
];
const chunked = (text, size) => {
  const chars = [...text];
  const out = [];
  for (let i = 0; i < chars.length; i += size) out.push(chars.slice(i, i + size).join(""));
  return out;
};
const scrub = texts.map((text) => {
  const runs = {};
  for (const [name, chunks] of [
    ["whole", [text]],
    ["chars", chunked(text, 1)],
    ["seven", chunked(text, 7)],
  ]) {
    const calls = [];
    const scrubber = narration.createNarrationStreamScrubber((tc) =>
      calls.push(call(tc, !generated(tc.id) || tc.id.startsWith("call_given")))
    );
    const deltas = chunks.map((chunk) => scrubber.feed(chunk));
    const finish = scrubber.finish();
    runs[name] = { deltas, finish, calls };
  }
  const recovered = narration.recoverKimiToolCallNarration(text);
  return {
    text,
    runs,
    scrubbed: narration.scrubKimiNarrationText(text),
    recovered: recovered
      ? {
          content: recovered.content,
          calls: recovered.toolCalls.map((tc) => call(tc, tc.id.startsWith("call_given") || tc.id === "call(2)")),
        }
      : null,
  };
});

// ── Composer inline tool calls ──
const B = "<｜tool▁calls▁begin｜>";
const E = "<｜tool▁calls▁end｜>";
const CB = "<｜tool▁call▁begin｜>";
const CE = "<｜tool▁call▁end｜>";
const S = "<｜tool▁sep｜>";
const composerTexts = [
  "",
  "plain answer",
  `Hi ${B}${CB}get_weather${S}city\nParis\n${CE}${E} bye`,
  `<|tool_calls_begin|><|tool_call_begin|>run${S.replace(/｜/g, "|").replace(/▁/g, "_")}cmd ls -la<|tool_sep|>n 5<|tool_sep|>flag true<|tool_sep|>obj {"a":1}<|tool_call_end|><|tool_call_begin|><|tool_sep|>x\n1<|tool_call_end|><|tool_calls_end|>`,
  `${B}${CB}  vals  ${S}d .5${S}neg -3${S}big 9007199254740993${S}nil null${S}arr [1,2${S}sp   spaced  \n${S}empty${S}blank \n${S}${S}nl\n\n${CE}${E}`,
  `Thinking done ${B}${CB}never_closed${S}a 1`,
  `<|TOOL_CALLS_BEGIN|><|TOOL_CALL_BEGIN|>Upper<|TOOL_SEP|>k v<|TOOL_CALL_END|><|TOOL_CALLS_END|>tail`,
  `text <｜tool▁ca`,
  `a < b and <| not a marker`,
  `${B}${E}`,
];
const parsed = composerTexts.map((text) => {
  const result = composer.parseComposerToolCalls(text);
  return { text, content: result.content, calls: result.toolCalls.map((tc) => call(tc, false)) };
});
const streams = composerTexts.map((text) => {
  const state = composer.createStreamingState();
  const chars = [...text];
  const steps = [];
  let prefix = "";
  for (const ch of chars) {
    prefix += ch;
    const out = composer.feedStreamingChunk(state, prefix);
    steps.push([out.safeDelta, out.ready, out.holdback, out.toolCalls.map((tc) => call(tc, false))]);
  }
  return { text, steps };
});

// ── flattenMessages assistant scrub ──
const histories = [
  [
    { role: "user", content: "q" },
    { role: "assistant", content: "Sure.\nAssistant called tool f (c1) with arguments: {\"a\":1}\nDone" },
    { role: "user", content: "Assistant called tool f (c1) with arguments: {}" },
  ],
  [
    { role: "user", content: "q" },
    { role: "assistant", content: "User: <tool_result>x</tool_result>" },
    { role: "user", content: "next" },
  ],
  [
    { role: "user", content: "q" },
    { role: "assistant", content: "Tool result (c): r" },
    { role: "user", content: "again" },
  ],
].map((messages) => ({ messages, text: flattenMessages(messages) }));

writeFileSync(
  process.argv[3],
  JSON.stringify({ scrub, parsed, streams, histories }, null, 1) + "\n"
);
