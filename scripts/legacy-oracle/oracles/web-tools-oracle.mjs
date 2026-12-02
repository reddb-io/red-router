// Legacy prompt-level tool calls of the web-session executors
// (open-sse/translator/webTools.ts with utils/tagBlocks.ts): the tool
// contract, the user-turn reminder, the request messages, the loose JSON
// reading, the fuzzy tool-name resolution and the `<tool>`/`<tool_call>`
// parsing with its nonce binding. `Math.random` is pinned so the nonce is
// fixed. Tool parameter objects use sorted keys: the Rust side serializes
// with sorted keys (serde_json without preserve_order).
// argv[2] is the legacy open-sse directory, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.argv[2];
const read = (path) => readFileSync(join(root, path), "utf8");
const dir = join(tmpdir(), "red-router-oracle", "web-tools");
const copy = (path) => {
  mkdirSync(dirname(join(dir, path)), { recursive: true });
  writeFileSync(join(dir, path), read(path));
  return pathToFileURL(join(dir, path)).href;
};
copy("utils/tagBlocks.ts");
const web = await import(copy("translator/webTools.ts"));
Math.random = () => 0.123456789;

const tools = [
  { type: "function", function: { name: "get_weather", description: "Weather by city", parameters: { properties: { city: { type: "string" } }, type: "object" } } },
  { type: "function", function: { name: "read_file", parameters: { properties: { path: { type: "string" } }, required: ["path"], type: "object" } } },
  { type: "function", function: { name: "listDirectory", description: "" } },
  { type: "function", function: { description: "nameless" } },
  { type: "function", function: { name: " get_weather " } },
];
const prompt = web.serializeToolsToPrompt(tools);
const nonce = web.getToolNonce(tools);
const emptyPrompt = web.serializeToolsToPrompt([{ type: "function", function: { description: "x" } }]);

const messageSets = [
  [{ role: "system", content: "S" }, { role: "user", content: "Hi" }, { role: "assistant", content: "Hello" }, { role: "user", content: "Weather?" }],
  [{ role: "user", content: [{ type: "text", text: "Look" }] }, { role: "tool", content: "out" }],
  [{ role: "assistant", content: "only" }],
  [{ role: "user", content: null }, { role: "user", content: "earlier" }],
];
const prepared = messageSets.map((messages) => ({
  messages,
  effective: web.prepareToolMessages({ tools }, messages).effectiveMessages,
  untouched: web.prepareToolMessages({ tools: [] }, messages).hasTools,
}));

const loose = [
  '{"a": 1}',
  "```json\n{\"a\": [1, 2,]}\n```",
  "{'path': 'C:\\\\x', \"q\": 'it\"s'}",
  "{name: 'x', arguments: {flag: True, other: None, f: False}}",
  "[1, 2]",
  "not json",
  "```python\n{'a': 'b'}```",
  '{"text": "True None", key_2: 1}',
];
const looseCases = loose.map((raw) => ({ raw, parsed: web.parseLooseJsonObject(raw) }));

const names = web.getRequestedToolNames(tools);
const resolveCases = ["get_weather", "GetWeather", "get-weather", "weather", "get_wether", "read", "readfile", "list_directory", "zzz", "file_read"].map((emitted) => ({ emitted, resolved: web.resolveRequestedToolName(emitted, names) }));
const ambiguous = web.getRequestedToolNames([{ function: { name: "fetch_a" } }, { function: { name: "fetch_b" } }]);
const ambiguousCases = ["fetch_c", "fetch_a", "fetchab"].map((emitted) => ({ emitted, resolved: web.resolveRequestedToolName(emitted, ambiguous) }));

const texts = [
  "Plain answer.",
  `Let me check.\n<tool>{"name": "get_weather", "arguments": {"city": "Paris"}, "_nonce": "${nonce}"}</tool>\nDone.`,
  `<tool>{"name": "GetWeather", "arguments": "{\\"city\\": \\"Rome\\"}"}</tool> and <tool>{"name":"read_file","arguments":{"path":"a"},"_nonce":"wrong"}</tool>`,
  `<tool_call name="ignored">{"command": "read_file", "arguments": {"path": "b"}}</tool_call>`,
  "<tool_call\n  foo=1>{'name': 'listDirectory', 'arguments': {}}</tool_call> trailing",
  "<tool>not json</tool> text",
  `Text before <tool>{"name": "unknown_tool"}</tool> after\n\n\n\nmore`,
  "<tool_callx>{\"name\":\"x\"}</tool_callx> <tool>{\"name\": \"read_file\", \"arguments\": null, \"_nonce\": null}</tool>",
  "<tool>{\"name\":\"get_weather\"} unterminated",
  "line1\n  <tool>{\"name\":\"read_file\",\"arguments\":{}}</tool>  \nline3",
];
const parsedTexts = texts.map((text) => ({ text, withTools: web.parseToolCallsFromText(text, "seed", tools), withoutTools: web.parseToolCallsFromText(text, "seed", undefined) }));

writeFileSync(
  process.argv[3],
  JSON.stringify({ tools, nonce, prompt, emptyPrompt, prepared, looseCases, resolveCases, ambiguousCases, parsedTexts }, null, 1) + "\n"
);
