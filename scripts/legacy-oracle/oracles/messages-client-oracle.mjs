// Legacy translation of an Anthropic Messages client through the OpenAI hub:
// the request translator `claudeToOpenAIRequest`
// (open-sse/translator/request/claude-to-openai.ts), the whole-answer
// converter `convertOpenAINonStreamingToClaude`
// (open-sse/handlers/responseTranslator.ts) and the stream translator
// `openaiToClaudeResponse` (open-sse/translator/response/openai-to-claude.ts).
//
// The request translator is imported as is. The other two modules import the
// provider registry, so the converter is cut out of its source by name and the
// stream translator runs from a copy whose two heavy imports are replaced by
// the constant and the function they stand for (both checked against their
// sources). Date.now and crypto.randomUUID are pinned. argv[2] is the legacy
// checkout URL, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];
const NOW = 1_700_000_000_000;
Date.now = () => NOW;
globalThis.crypto.randomUUID = () => "00000000-0000-4000-8000-000000000000";
delete process.env.OMNIROUTE_SYSTEM_INSTRUCTION_APPEND;
delete process.env.OMNIROUTE_STRIP_SYSTEM_PREAMBLE;

const read = (path) => readFileSync(fileURLToPath(`${root}${path}`), "utf8").replace(/\r\n/g, "\n");
const dir = join(tmpdir(), "red-router-oracle", "messages-client");
mkdirSync(dir, { recursive: true });
const write = (name, text) => {
  writeFileSync(join(dir, name), text);
  return pathToFileURL(join(dir, name)).href;
};
/** The text of a top-level function: its declaration to the first closing
 * brace at the start of a line. */
function cut(source, name) {
  const start = source.search(new RegExp(`(export )?function ${name}\\(`));
  if (start < 0) throw new Error(`function ${name} not found`);
  const end = source.indexOf("\n}", start);
  if (end < 0) throw new Error(`function ${name} has no end`);
  return source.slice(start, end + 2).replace(/^export /, "");
}
const swap = (source, from, to) => {
  if (!source.includes(from)) throw new Error(`source changed: ${from}`);
  return source.replace(from, () => to);
};

const { claudeToOpenAIRequest } = await import(`${root}open-sse/translator/request/claude-to-openai.ts`);
const { normalizeOpenAIToolNames } = await import(`${root}open-sse/translator/helpers/toolCallHelper.ts`);

if (!read("open-sse/translator/request/openai-to-claude.ts").includes('export const CLAUDE_OAUTH_TOOL_PREFIX = "proxy_";')) {
  throw new Error("CLAUDE_OAUTH_TOOL_PREFIX changed");
}
const sanitizeToolId = cut(read("open-sse/translator/helpers/schemaCoercion.ts"), "sanitizeToolId");

let streamSource = read("open-sse/translator/response/openai-to-claude.ts");
streamSource = swap(streamSource, 'import { CLAUDE_OAUTH_TOOL_PREFIX } from "../request/openai-to-claude.ts";', 'const CLAUDE_OAUTH_TOOL_PREFIX = "proxy_";');
streamSource = swap(streamSource, 'import { sanitizeToolId } from "../helpers/schemaCoercion.ts";', sanitizeToolId);
streamSource = streamSource
  .replace(/from "\.\.\/\.\.\/([^"]+)"/g, (_, path) => `from "${root}open-sse/${path}"`)
  .replace(/from "\.\.\/([^"]+)"/g, (_, path) => `from "${root}open-sse/translator/${path}"`);
const { openaiToClaudeResponse } = await import(write("openai-to-claude.ts", streamSource));

const wholeSource = read("open-sse/handlers/responseTranslator.ts");
const { convertOpenAINonStreamingToClaude } = await import(
  write(
    "whole.ts",
    `import { getAnyReasoningValue } from "${root}open-sse/utils/reasoningFields.ts";
import { restoreClaudeToolName } from "${root}open-sse/services/claudeCodeToolRemapper.ts";
type JsonRecord = Record<string, unknown>;
${sanitizeToolId}
${["toRecord", "toString", "toNumber", "resolveReasoningText"].map((name) => cut(wholeSource, name)).join("\n")}
export ${cut(wholeSource, "convertOpenAINonStreamingToClaude")}
`
  )
);

// ── Request cases: [name, model, body, stream, credentials] ──
const user = (content) => ({ role: "user", content });
const assistant = (content) => ({ role: "assistant", content });
const text = (value, extra = {}) => ({ type: "text", text: value, ...extra });
const toolUse = (id, name, input) => ({ type: "tool_use", id, name, input });
const toolResult = (id, content, extra = {}) => ({ type: "tool_result", tool_use_id: id, content, ...extra });
const png = { type: "image", source: { type: "base64", media_type: "image/png", data: "AAAA" } };
const urlImage = { type: "image", source: { type: "url", url: "https://example.test/a.png" } };
const cache = { cache_control: { type: "ephemeral" } };
const weather = { name: "get_weather", description: "Weather", input_schema: { type: "object", properties: { city: { type: "string" } }, required: ["city"] } };
const webSearch = { type: "web_search_20250305", name: "web_search", max_uses: 3, allowed_domains: [" a.test ", "", 5, "b.test"], blocked_domains: ["x.test"], user_location: { type: "approximate", country: "BR" } };
const preserve = { _preserveCacheControl: true };
const responsesTarget = { _targetFormat: "openai-responses" };

const requestCases = [
  ["directive, no system", "gpt-x", { messages: [user("hi")] }, false, null, "  Speak plainly  "],
  ["directive, system string", "gpt-x", { system: "Read carefully.", messages: [user("hi")] }, true, null, "Speak plainly"],
  ["directive, cached system block", "gpt-x", { system: [text("One.", cache)], messages: [user("hi")] }, true, preserve, "Speak plainly"],
  ["plain text", "gpt-x", { max_tokens: 100, messages: [user("hi")] }, true, null],
  ["not streaming", "gpt-x", { max_tokens: 100, messages: [user("hi")] }, false, null],
  ["sampling fields", "gpt-x", { max_tokens: 5, temperature: 0, top_p: 0.5, top_k: 4, stop_sequences: ["END", "STOP"], metadata: { user_id: "u" }, messages: [user("hi")] }, true, null],
  ["null sampling fields", "gpt-x", { temperature: null, top_p: null, stop_sequences: null, messages: [user("hi")] }, true, null],
  ["no max tokens", "gpt-x", { messages: [user("hi")] }, true, null],
  ["zero max tokens", "gpt-x", { max_tokens: 0, messages: [user("hi")] }, true, null],
  ["negative max tokens", "gpt-x", { max_tokens: -5, messages: [user("hi")] }, true, null],
  ["fractional max tokens", "gpt-x", { max_tokens: 0.5, messages: [user("hi")] }, true, null],
  ["max tokens with tools is raised", "gpt-x", { max_tokens: 4096, tools: [weather], messages: [user("hi")] }, true, null],
  ["large max tokens with tools kept", "gpt-x", { max_tokens: 64000, tools: [weather], messages: [user("hi")] }, true, null],
  ["max tokens with empty tools", "gpt-x", { max_tokens: 4096, tools: [], messages: [user("hi")] }, true, null],
  ["system string", "gpt-x", { system: "You are terse.", messages: [user("hi")] }, true, null],
  ["system empty string", "gpt-x", { system: "", messages: [user("hi")] }, true, null],
  ["system blocks joined", "gpt-x", { system: [text("One."), text(""), text("Two.", cache), { type: "text" }], messages: [user("hi")] }, true, null],
  ["system empty array", "gpt-x", { system: [], messages: [user("hi")] }, true, null],
  ["system blocks all empty", "gpt-x", { system: [text("")], messages: [user("hi")] }, true, null],
  ["system string elements dropped", "gpt-x", { system: ["loose", text("kept")], messages: [user("hi")] }, true, null],
  ["system object", "gpt-x", { system: { text: "ignored" }, messages: [user("hi")] }, true, null],
  ["billing header string", "gpt-x", { system: "x-anthropic-billing-header: cc_version=1; cch=ab\nReal prompt", messages: [user("hi")] }, true, null],
  ["billing header crlf and case", "gpt-x", { system: "X-Anthropic-Billing-Header: v\r\nReal\nprompt", messages: [user("hi")] }, true, null],
  ["billing header only", "gpt-x", { system: "x-anthropic-billing-header: v", messages: [user("hi")] }, true, null],
  ["billing header not first", "gpt-x", { system: "Lead\nx-anthropic-billing-header: v\nTail", messages: [user("hi")] }, true, null],
  ["billing header block", "gpt-x", { system: [text("x-anthropic-billing-header: v\n"), text("x-anthropic-billing-header: v\nKept"), text("Tail")], messages: [user("hi")] }, true, null],
  ["system cache control preserved", "gpt-x", { system: [text("One."), text("x-anthropic-billing-header: v\nTwo.", cache), "loose", { type: "text" }, { type: "text", text: 5, cache_control: null }], messages: [user("hi")] }, true, preserve],
  ["system without markers under preserve", "gpt-x", { system: [text("One."), text("Two.")], messages: [user("hi")] }, true, preserve],
  ["system markers without preserve", "gpt-x", { system: [text("One.", cache)], messages: [user([text("hi", cache)])] }, true, null],
  ["text cache control preserved", "gpt-x", { messages: [user([text("a", cache), text("b")]), assistant([text("c", cache)])] }, true, preserve],
  ["single text block collapses", "gpt-x", { messages: [user([text("only")])] }, true, null],
  ["single text block with marker under preserve", "gpt-x", { messages: [user([text("only", cache)])] }, true, preserve],
  ["text block without text", "gpt-x", { messages: [user([{ type: "text" }]), user([{ type: "text", text: null }, text("x")])] }, true, null],
  ["several text blocks", "gpt-x", { messages: [user([text("a"), text("b")])] }, true, null],
  ["images", "gpt-x", { messages: [user([text("look"), png, urlImage, { type: "image", source: { type: "file", file_id: "f" } }, { type: "image" }, { type: "image", source: { type: "url", url: 5 } }])] }, true, null],
  ["image only", "gpt-x", { messages: [user([png])] }, true, null],
  ["image without fields", "gpt-x", { messages: [user([{ type: "image", source: { type: "base64" } }])] }, true, null],
  ["document block dropped", "gpt-x", { messages: [user([{ type: "document", source: { type: "base64", media_type: "application/pdf", data: "JVBERi0=" } }, text("read it")])] }, true, null],
  ["only unknown blocks", "gpt-x", { messages: [user([{ type: "document", source: {} }]), user("next")] }, true, null],
  ["empty content array", "gpt-x", { messages: [user([]), assistant([])] }, true, null],
  ["content of other types", "gpt-x", { messages: [{ role: "user" }, { role: "user", content: null }, { role: "user", content: 5 }, { role: "user", content: { type: "text", text: "x" } }, user("kept")] }, true, null],
  ["roles", "gpt-x", { messages: [{ role: "tool", content: "t" }, { role: "developer", content: "d" }, { content: "none" }, { role: "assistant", content: "a" }] }, true, null],
  ["system turn first stays", "gpt-x", { messages: [{ role: "system", content: "first" }, user("hi"), { role: "system", content: "later" }, { role: "system", content: [text("blocks")] }] }, true, null],
  ["system turn after translator system", "gpt-x", { system: "top", messages: [{ role: "system", content: "hook" }, user("hi")] }, true, null],
  ["thinking with text", "gpt-x", { messages: [user("q"), assistant([{ type: "thinking", thinking: "because", signature: "sig" }, text("answer")])] }, true, null],
  ["thinking variants", "gpt-x", { messages: [assistant([{ type: "thinking", text: "from text" }, text("a")]), assistant([{ type: "thinking" }, text("b")]), assistant([{ type: "thinking", thinking: "first" }, { type: "thinking", thinking: "last" }, text("c")]), assistant([{ type: "redacted_thinking", data: "x" }, text("d")]), assistant([{ type: "thinking", thinking: "kept" }, { type: "redacted_thinking", data: "x" }, text("e")])] }, true, null],
  ["thinking only", "gpt-x", { messages: [assistant([{ type: "thinking", thinking: "alone" }]), assistant([{ type: "redacted_thinking", data: "x" }]), user([{ type: "thinking", thinking: "user side" }]), user([{ type: "thinking", thinking: "user side" }, text("u")])] }, true, null],
  ["tool use and result", "gpt-x", { messages: [user("weather?"), assistant([text("checking"), toolUse("toolu_1", "get_weather", { city: "Rio", unit: "c" })]), user([toolResult("toolu_1", "sunny")]), assistant("It is sunny.")] }, true, null],
  ["tool use inputs", "gpt-x", { messages: [assistant([toolUse("a", "t", '{"raw":1}'), toolUse("b", "t", ""), toolUse("c", "t", null), toolUse("d", "t", 0), toolUse("e", "t", [1, 2]), toolUse("f", "t", 7), { type: "tool_use", id: "g", name: "t" }])] }, true, null],
  ["tool use with thinking and no text", "gpt-x", { messages: [assistant([{ type: "thinking", thinking: "plan" }, toolUse("a", "t", {})]), user([toolResult("a", "ok")])] }, true, null],
  ["tool use with image part", "gpt-x", { messages: [assistant([text("see"), png, toolUse("a", "t", {})]), user([toolResult("a", "ok")])] }, true, null],
  ["tool use from a user role", "gpt-x", { messages: [user([toolUse("a", "t", {})]), user([toolResult("a", "ok")])] }, true, null],
  ["tool use without id or name", "gpt-x", { messages: [assistant([{ type: "tool_use", input: { x: 1 } }]), user("next")] }, true, null],
  ["tool result contents", "gpt-x", { messages: [assistant([toolUse("a", "t", {}), toolUse("b", "t", {}), toolUse("c", "t", {}), toolUse("d", "t", {}), toolUse("e", "t", {}), toolUse("f", "t", {})]), user([toolResult("a", [text("line 1"), text("line 2")]), toolResult("b", { code: 1 }), toolResult("c", null), toolResult("d", ""), toolResult("e", 12), toolResult("f", [{ type: "json", value: 1 }], { is_error: true })])] }, true, null],
  ["tool result missing content", "gpt-x", { messages: [assistant([toolUse("a", "t", {})]), user([{ type: "tool_result", tool_use_id: "a" }])] }, true, null],
  ["tool result text entries", "gpt-x", { messages: [assistant([toolUse("a", "t", {}), toolUse("b", "t", {})]), user([toolResult("a", [{ type: "text" }, text("x"), { type: "text", text: null }]), toolResult("b", [{ type: "text" }])])] }, true, null],
  ["tool result with images", "gpt-x", { messages: [assistant([toolUse("a", "t", {}), toolUse("b", "t", {}), toolUse("c", "t", {})]), user([toolResult("a", [text("caption"), png]), toolResult("b", [png]), toolResult("c", [urlImage, { type: "image", source: { type: "url", url: "" } }, { type: "image", source: { type: "file" } }])])] }, true, null],
  ["tool result with trailing text", "gpt-x", { messages: [assistant([toolUse("a", "t", {})]), user([toolResult("a", "done"), text("and now?")])] }, true, null],
  ["tool result with several parts", "gpt-x", { messages: [assistant([toolUse("a", "t", {})]), user([text("before"), toolResult("a", "done"), text("after")])] }, true, null],
  ["tool results split across turns", "gpt-x", { messages: [assistant([toolUse("a", "t", {}), toolUse("b", "t", {})]), user([toolResult("b", "second")]), user("interleaved"), user([toolResult("a", "first")]), assistant("done")] }, true, null],
  ["tool result before its call", "gpt-x", { messages: [user([toolResult("a", "early")]), assistant([toolUse("a", "t", {})]), user("next")] }, true, null],
  ["orphan tool result", "gpt-x", { messages: [user("hi"), user([toolResult("ghost", "orphan")]), user([toolResult("ghost2", "orphan"), text("with text")]), assistant("ok")] }, true, null],
  ["duplicate tool results", "gpt-x", { messages: [assistant([toolUse("a", "t", {})]), user([toolResult("a", "first"), toolResult("a", "second")])] }, true, null],
  ["duplicate call ids", "gpt-x", { messages: [assistant([toolUse("a", "t", {}), toolUse("a", "t", {})]), user([toolResult("a", "once")]), assistant([toolUse("a", "t", {})]), user([toolResult("a", "again")])] }, true, null],
  ["unanswered tool calls", "gpt-x", { messages: [assistant([toolUse("a", "t", {}), toolUse("b", "t", {}), toolUse("c", "t", {})]), user([toolResult("b", "only b")]), assistant([toolUse("d", "t", {})])] }, true, null],
  ["unanswered then user text", "gpt-x", { messages: [assistant([toolUse("a", "t", {})]), user("never mind"), assistant([toolUse("b", "t", {})]), user([toolResult("b", "ok")])] }, true, null],
  ["ensure user turn", "gpt-x", { messages: [assistant([toolUse("a", "t", {})]), user([toolResult("a", "ok")])] }, true, { _ensureUserTurn: true }],
  ["ensure user turn not needed", "gpt-x", { messages: [user("hi")] }, true, { _ensureUserTurn: true }],
  ["ensure user turn with system only", "gpt-x", { system: "s", messages: [] }, true, { _ensureUserTurn: true }],
  ["tools", "gpt-x", { tools: [weather, { name: "  padded  ", description: null, input_schema: { type: "object" } }, { name: "no_schema" }, { name: "array_schema", input_schema: [] }, { name: "string_type", input_schema: { type: "string" } }, { name: "null_props", input_schema: { type: "object", properties: null, additionalProperties: false } }, { name: "" }, { name: 5 }, { description: "nameless" }, null, "text", ["a"]], messages: [user("hi")] }, true, null],
  ["tools all invalid", "gpt-x", { tools: [{ name: " " }, null], messages: [user("hi")] }, true, null],
  ["tools not an array", "gpt-x", { tools: { name: "x" }, messages: [user("hi")] }, true, null],
  ["server web search as a function", "gpt-x", { tools: [webSearch, weather], tool_choice: { type: "tool", name: "web_search" }, messages: [user("hi")] }, true, null],
  ["server web search for a Responses target", "gpt-x", { tools: [webSearch, weather, { type: "web_search_20250305", name: "web_search" }, { type: "web_search_2025", name: "web_search" }, { type: "web_search_20250305", name: "other" }, { type: "web_search_20250305", name: "web_search", user_location: ["x"], allowed_domains: "a.test" }], tool_choice: { type: "tool", name: "web_search" }, messages: [user("hi")] }, true, responsesTarget],
  ["Responses target without server search", "gpt-x", { tools: [weather], tool_choice: { type: "tool", name: "web_search" }, messages: [user("hi")] }, true, responsesTarget],
  ["other target hint", "gpt-x", { tools: [webSearch], messages: [user("hi")] }, true, { _targetFormat: "gemini" }],
  ...[["auto", { type: "auto" }], ["none", { type: "none" }], ["any", { type: "any" }], ["tool", { type: "tool", name: "get_weather" }], ["tool without name", { type: "tool" }], ["unknown type", { type: "strict" }], ["no type", { name: "x" }], ["string", "required"], ["empty string", ""], ["null", null], ["number", 3], ["array", ["auto"]], ["parallel flag", { type: "auto", disable_parallel_tool_use: true }]].map(([name, choice]) => [`tool choice ${name}`, "gpt-x", { tools: [weather], tool_choice: choice, messages: [user("hi")] }, true, null]),
  ...[0, -1, 1, 1024, 1025, 10240, 10241, 131071, 131072, 500000, 1.5, "2000", null].map((budget) => [`thinking budget ${JSON.stringify(budget)}`, "gpt-x", { thinking: { type: "enabled", budget_tokens: budget }, messages: [user("hi")] }, true, null]),
  ["thinking adaptive", "gpt-x", { thinking: { type: "adaptive" }, messages: [user("hi")] }, true, null],
  ["thinking disabled with budget", "gpt-x", { thinking: { type: "disabled", budget_tokens: 4000 }, messages: [user("hi")] }, true, null],
  ["thinking not an object", "gpt-x", { thinking: "enabled", messages: [user("hi")] }, true, null],
  ...["high", "LOW", "xhigh", "Max", "", 3, null].map((effort) => [`output effort ${JSON.stringify(effort)}`, "gpt-x", { output_config: { effort }, thinking: { type: "enabled", budget_tokens: 2000 }, messages: [user("hi")] }, true, null]),
  ["output config not an object", "gpt-x", { output_config: "high", messages: [user("hi")] }, true, null],
  ["no messages", "gpt-x", { system: "only system" }, true, null],
  ["messages not an array", "gpt-x", { messages: "hi" }, true, null],
  ["empty body", "gpt-x", {}, true, null],
  ["claude code turn", "deepseek-chat", { model: "claude-sonnet-4-5", max_tokens: 32000, stream: true, system: [text("x-anthropic-billing-header: cc_version=2.1; cc_entrypoint=cli;\n"), text("You are Claude Code.", cache), text("Environment facts.", cache)], thinking: { type: "enabled", budget_tokens: 31999 }, metadata: { user_id: "user_x" }, tools: [{ name: "Bash", description: "Run a command", input_schema: { type: "object", properties: { command: { type: "string" } }, required: ["command"] } }, { name: "Read", description: "Read a file", input_schema: { type: "object", properties: { file_path: { type: "string" } }, required: ["file_path"] } }], messages: [user([text("<system-reminder>ctx</system-reminder>"), text("list files", cache)]), assistant([{ type: "thinking", thinking: "I should run ls.", signature: "s" }, text("Listing."), toolUse("toolu_01", "Bash", { command: "ls" })]), user([toolResult("toolu_01", [text("a.txt\nb.txt")]), text("<system-reminder>hook</system-reminder>")]), { role: "system", content: "SessionStart hook context" }, assistant([toolUse("toolu_02", "Read", { file_path: "a.txt" }), toolUse("toolu_03", "Read", { file_path: "b.txt" })]), user([toolResult("toolu_03", "B"), toolResult("toolu_02", "A", cache)])] }, true, null],
];

// ── Whole-answer cases: [name, chat completion, tool name map, requested thinking] ──
const completion = (message, finish = "stop", extra = {}) => ({ id: "chatcmpl-abc123", object: "chat.completion", created: 1, model: "gpt-x", choices: [{ index: 0, message: { role: "assistant", ...message }, finish_reason: finish }], usage: { prompt_tokens: 10, completion_tokens: 4, total_tokens: 14 }, ...extra });
const call = (id, name, args) => ({ id, type: "function", function: { name, arguments: args } });
const wholeCases = [
  ["text", completion({ content: "Hello" }), null, undefined],
  ["empty text", completion({ content: "" }), null, undefined],
  ["null content", completion({ content: null }), null, undefined],
  ["missing content", completion({}), null, undefined],
  ["content parts are not text", completion({ content: [{ type: "text", text: "x" }] }), null, undefined],
  ["reasoning then text", completion({ content: "Answer", reasoning_content: "Because" }), null, undefined],
  ["reasoning thinking on", completion({ content: "Answer", reasoning_content: "Because" }), null, true],
  ["reasoning thinking off", completion({ content: "Answer", reasoning_content: "Because" }), null, false],
  ["reasoning only", completion({ content: null, reasoning_content: "Only thought" }), null, undefined],
  ["reasoning only thinking off", completion({ content: null, reasoning_content: "Only thought" }), null, false],
  ["reasoning only thinking on", completion({ reasoning: "Only thought" }), null, true],
  ["nothing thinking off", completion({ content: null }), null, false],
  ["reasoning aliases", completion({ content: "x", reasoning: "r", reasoning_text: "rt", thinking: "t", thought: "th" }), null, undefined],
  ["reasoning_text", completion({ content: "x", reasoning_content: "", reasoning_text: "rt", thought: "th" }), null, undefined],
  ["thinking alias", completion({ content: "x", thinking: "t", thought: "th" }), null, undefined],
  ["thought alias", completion({ content: "x", thought: "th" }), null, undefined],
  ["reasoning details", completion({ content: "x", reasoning_details: [{ type: "reasoning.text", text: "one " }, { content: "two" }, { text: "", content: " three" }, null, "str", { data: "enc" }] }), null, undefined],
  ["reasoning placeholder kept", completion({ content: "x", reasoning_content: "(prior reasoning summary unavailable)" }), null, undefined],
  ["reasoning not a string", completion({ content: "x", reasoning_content: { a: 1 }, reasoning: 5 }), null, undefined],
  ["tool call", completion({ content: null, tool_calls: [call("call_1", "get_weather", '{"city":"Rio","unit":"c"}')] }, "tool_calls"), null, undefined],
  ["text and tool calls", completion({ content: "Checking", tool_calls: [call("call_1", "a", "{}"), call("call_2", "b", '{"x":[1,2]}')] }, "tool_calls"), null, undefined],
  ["reasoning and tool call", completion({ content: null, reasoning_content: "plan", tool_calls: [call("call_1", "a", "{}")] }, "tool_calls"), null, undefined],
  ["reasoning and tool call thinking off", completion({ content: null, reasoning_content: "plan", tool_calls: [call("call_1", "a", "{}")] }, "tool_calls"), null, false],
  ["tool arguments empty", completion({ content: null, tool_calls: [call("call_1", "a", ""), { id: "call_2", function: { name: "b" } }, { id: "call_3", function: { name: "c", arguments: null } }, { id: "call_4", function: { name: "d", arguments: { already: "object" } } }, { id: "call_5", function: { name: "e", arguments: 0 } }, { id: "call_6", function: { name: "f", arguments: [1] } }] }, "tool_calls"), null, undefined],
  ["tool arguments not json", completion({ content: null, tool_calls: [call("call_1", "a", "{broken")] }, "tool_calls"), null, undefined],
  ["tool arguments blank", completion({ content: null, tool_calls: [call("call_1", "a", "   ")] }, "tool_calls"), null, undefined],
  ["tool arguments scalar json", completion({ content: null, tool_calls: [call("call_1", "a", "5"), call("call_2", "b", '"text"'), call("call_3", "c", "null"), call("call_4", "d", " [1] ")] }, "tool_calls"), null, undefined],
  ["tool ids sanitised", completion({ content: null, tool_calls: [call("call:1/x y", "a", "{}"), call("functions.b:0", "b", "{}"), call("id-ok_1", "c", "{}"), call("é😀", "d", "{}"), { function: { name: "e", arguments: "{}" } }, { id: 7, function: { name: "f", arguments: "{}" } }, call("", "g", "{}")] }, "tool_calls"), null, undefined],
  ["tool shapes", completion({ content: null, tool_calls: [null, "x", {}, { id: "call_1" }, { id: "call_2", function: "bad" }, { id: "call_3", function: { name: 5, arguments: "{}" } }] }, "tool_calls"), null, undefined],
  ["tool calls not an array", completion({ content: "x", tool_calls: { id: "call_1" } }), null, undefined],
  ["tool calls empty", completion({ tool_calls: [] }), null, undefined],
  ["tool names restored", completion({ content: null, tool_calls: [call("c1", "bash", "{}"), call("c2", "Bash", "{}"), call("c3", "croncreate", "{}"), call("c4", "apply_patch", "{}"), call("c5", "READ", "{}"), call("c6", "my_tool", "{}"), call("c7", "subagents", "{}"), call("c8", "SubDispatch", "{}"), call("c9", "", "{}")] }, "tool_calls"), null, undefined],
  ["tool names with a map", completion({ content: null, tool_calls: [call("c1", "mcp_srv_tool", "{}"), call("c2", "bash", "{}"), call("c3", "MY_TOOL", "{}"), call("c4", "same", "{}"), call("c5", "read", "{}"), call("c6", "Write", "{}"), call("c7", "grep", "{}"), call("c8", "other", "{}")] }, "tool_calls"), [["mcp_srv_tool", "mcp__srv__tool"], ["my_tool", "My-Tool"], ["same", "same"], ["read", "read"], ["Write", "Write"], ["Grep", "Grep"], ["bash", "Shell"]], undefined],
  ["tool names identity entries", completion({ content: null, tool_calls: [call("c1", "croncreate", "{}"), call("c2", "CUSTOM", "{}"), call("c3", "custom", "{}")] }, "tool_calls"), [["croncreate", "croncreate"], ["custom", "custom"]], undefined],
  ...["stop", "length", "tool_calls", "content_filter", "function_call", "end_turn", "MALFORMED_FUNCTION_CALL", "", null, 5].map((finish) => [`finish ${JSON.stringify(finish)}`, completion({ content: "x" }, finish), null, undefined]),
  ["finish missing", { id: "chatcmpl-1", object: "chat.completion", model: "m", choices: [{ message: { content: "x" } }] }, null, undefined],
  ["usage with cache", completion({ content: "x" }, "stop", { usage: { prompt_tokens: 100, completion_tokens: 7, prompt_tokens_details: { cached_tokens: 60, cache_creation_tokens: 10 }, completion_tokens_details: { reasoning_tokens: 3 } } }), null, undefined],
  ["usage cache read only", completion({ content: "x" }, "stop", { usage: { prompt_tokens: 100, completion_tokens: 7, prompt_tokens_details: { cached_tokens: 60 } } }), null, undefined],
  ["usage responses naming ignored", completion({ content: "x" }, "stop", { usage: { input_tokens: 9, output_tokens: 2, input_tokens_details: { cached_tokens: 4 } } }), null, undefined],
  ["usage strings and junk", completion({ content: "x" }, "stop", { usage: { prompt_tokens: "12", completion_tokens: " 3 ", prompt_tokens_details: { cached_tokens: "abc", cache_creation_tokens: "2" } } }), null, undefined],
  ["usage fractional", completion({ content: "x" }, "stop", { usage: { prompt_tokens: 1.5, completion_tokens: 2.25 } }), null, undefined],
  ["usage missing", { id: "chatcmpl-1", object: "chat.completion", model: "m", choices: [{ message: { content: "x" }, finish_reason: "stop" }] }, null, undefined],
  ["usage not an object", completion({ content: "x" }, "stop", { usage: "none" }), null, undefined],
  ["id and model missing", { object: "chat.completion", choices: [{ message: { content: "x" }, finish_reason: "stop" }] }, null, undefined],
  ["id and model not strings", { id: 5, model: null, choices: [{ message: { content: "x" }, finish_reason: "stop" }] }, null, undefined],
  ["choices empty", { id: "chatcmpl-1", object: "chat.completion", model: "m", choices: [] }, null, undefined],
  ["choices missing but chat completion", { id: "chatcmpl-1", object: "chat.completion", model: "m" }, null, undefined],
  ["choice without message", { id: "chatcmpl-1", model: "m", choices: [{ finish_reason: "length" }] }, null, undefined],
  ["choice null", { id: "chatcmpl-1", model: "m", choices: [null] }, null, undefined],
  ["message not an object", { id: "chatcmpl-1", model: "m", choices: [{ message: "text", finish_reason: "stop" }] }, null, undefined],
  ["not a chat completion", { error: { message: "bad" } }, null, undefined],
  ["already a message", { id: "msg_1", type: "message", role: "assistant", content: [{ type: "text", text: "x" }] }, null, undefined],
  ["choices not an array", { object: "list", choices: "x" }, null, undefined],
];

// ── Stream cases: [name, { requestedThinking, toolNameMap }, chunks] ──
const chunk = (delta, finish = null, extra = {}) => ({ id: "chatcmpl-abc12345", object: "chat.completion.chunk", created: 1, model: "gpt-x", choices: [{ index: 0, delta, finish_reason: finish }], ...extra });
const usageChunk = (usage, extra = {}) => ({ id: "chatcmpl-abc12345", object: "chat.completion.chunk", model: "gpt-x", choices: [], usage, ...extra });
const usage = { prompt_tokens: 12, completion_tokens: 5, total_tokens: 17 };
const say = (content) => chunk({ content });
const think = (reasoning_content) => chunk({ reasoning_content });
const tool = (index, fields) => chunk({ tool_calls: [{ index, ...fields }] });
const fn = (name, args) => ({ function: { ...(name === undefined ? {} : { name }), ...(args === undefined ? {} : { arguments: args }) } });
const stop = (finish = "stop", extra = {}) => chunk({}, finish, extra);
const stopWithUsage = (finish = "stop") => chunk({}, finish, { usage });
const textStream = (...parts) => [...parts.map(say), stopWithUsage()];

const streamCases = [
  ["dsml with text", {}, textStream("Hi <｜DSML｜:read>\n<path> a.txt </path>\n</｜DSML｜:Read>bye")],
  ["dsml split parameters", { toolNameMap: [["my_tool", "My-Tool"]] }, textStream("<|DSML|:my_tool attr=\"a\"><parameter na", "me=\"url\"> <tag>x</tag> </parameter><arg> 5 </arg></|DSML|:my_tool>")],
  ["dsml multiple tools", {}, textStream("<｜DSML｜:a></｜DSML｜:a><|DSML|:b><p>é</p></|DSML|:b>")],
  ["dsml orphan closers", {}, textStream("echo\n</｜DSML｜parameter>\n</｜DSML｜invoke>\n</｜DSML｜tool_calls>\n")],
  ["dsml mixed closers", {}, textStream("echo\n</parameter>\n</invoke>\n</｜DSML｜tool_calls>\n")],
  ["dsml truncated", {}, textStream("hello <｜DSML｜:read><path>partial")],
  ["dsml partial marker", {}, textStream("hello <｜DSML｜:re", "ad><path>📚</path></｜DSML｜:read>")],
  ["dsml and native tool", {}, [say("<|DSML|:read></|DSML|:read>"), tool(0, { id: "call_1", ...fn("lookup", "{}") }), stop("stop"), usageChunk(usage)]],
  ["directive split", { directive: "Speak plainly" }, textStream("Speak ", "plainlyAnswer", "Speak plainly")],
  ["directive diverges", { directive: "Speak plainly" }, textStream("Speak ", "to me")],
  ["directive flush", { directive: "Speak plainly" }, textStream("Spe")],
  ["preamble opt-in", { stripSystem: true }, textStream("<analy", "sis>test</analysis>\n<summary>echo</summary> Final.")],
  ["preamble off by default", {}, textStream("<analysis>test</analysis>Final.")],
  ["preamble incomplete", { stripSystem: true }, textStream("<summary>test")],
  ["preamble only", { stripSystem: true }, textStream("<analysis>test</analysis>")],
  ["preamble long summary", { stripSystem: true }, textStream("<summary>" + "abc".repeat(400) + "</summary>Final.")],
  ["preamble prose", { stripSystem: true }, textStream("# Verification Process\n\nCheck references.\n\n<system-reminder>test</system-reminder>Answer.")],
  ["directive and preamble", { directive: "Speak plainly", stripSystem: true }, textStream("Speak plainly<system-reminder>test</system-reminder>Answer.")],
  ["text", {}, [chunk({ role: "assistant", content: "" }), say("Hel"), say("lo"), stopWithUsage()]],
  ["finish then usage chunk", {}, [say("Hi"), stop(), usageChunk(usage), null]],
  ["finish then flush", {}, [say("Hi"), stop(), null, null]],
  ["finish with usage null field", {}, [say("Hi"), stop("stop", { usage: null }), null]],
  ["finish chunk carries content, flushed", {}, [chunk({ content: "all at once" }, "stop"), null]],
  ["finish chunk carries content and usage", {}, [chunk({ content: "all at once" }, "stop", { usage })]],
  ["finish chunk carries content, usage follows", {}, [chunk({ content: "tail" }, "stop"), usageChunk(usage)]],
  ["finish chunk carries tool arguments, flushed", {}, [tool(0, { id: "call_1", ...fn("lookup", "") }), chunk({ tool_calls: [{ index: 0, ...fn(undefined, '{"q":1}') }] }, "tool_calls"), null]],
  ["finish chunk carries reasoning, flushed", {}, [chunk({ reasoning_content: "hmm" }, "stop"), null]],
  ["duplicate finish chunks", {}, [say("Hi"), stop(), stop(), usageChunk(usage), stop(), null]],
  ["duplicate finish with usage", {}, [say("Hi"), stopWithUsage(), stopWithUsage(), null]],
  ["content after pending finish", {}, [say("a"), stop(), say("b"), null]],
  ["usage only chunk first", {}, [usageChunk(usage), say("Hi"), stop(), null]],
  ["usage chunk mid stream", {}, [say("Hi"), usageChunk(usage), say(" there"), stop(), null]],
  ["flush without anything", {}, [null, null]],
  ["no finish at all", {}, [say("Hi"), null]],
  ["no choices key", {}, [{ id: "chatcmpl-abc12345", model: "m" }, say("Hi"), stopWithUsage()]],
  ["choice without delta", {}, [{ id: "chatcmpl-abc12345", model: "m", choices: [{ index: 0 }] }, { id: "chatcmpl-abc12345", model: "m", choices: [{ index: 0, delta: null, finish_reason: "stop" }], usage }]],
  ["usage with cache", {}, [say("Hi"), chunk({}, "stop", { usage: { prompt_tokens: 100, completion_tokens: 7, prompt_tokens_details: { cached_tokens: 60, cache_creation_tokens: 10 } } })]],
  ["usage responses naming", {}, [say("Hi"), stop(), usageChunk({ input_tokens: 50, output_tokens: 9, input_tokens_details: { cached_tokens: 20 } })]],
  ["usage mixed naming", {}, [say("Hi"), stop(), usageChunk({ prompt_tokens: "12", input_tokens: 30, completion_tokens: null, output_tokens: 4, prompt_tokens_details: { cached_tokens: null }, input_tokens_details: { cached_tokens: 5, cache_creation_tokens: 2 } })]],
  ["usage details junk", {}, [say("Hi"), stop(), usageChunk({ prompt_tokens: 10, completion_tokens: 1, prompt_tokens_details: 5, input_tokens_details: null })]],
  ["usage empty object", {}, [say("Hi"), stop(), usageChunk({})]],
  ["usage replaced by later chunk", {}, [chunk({ content: "Hi" }, null, { usage: { prompt_tokens: 1, completion_tokens: 1 } }), stop(), usageChunk(usage)]],
  ["usage fractional", {}, [say("Hi"), stop(), usageChunk({ prompt_tokens: 10.5, completion_tokens: 1, prompt_tokens_details: { cached_tokens: 0.25 } })]],
  ...[["chatcmpl-abc12345", {}], ["chatcmpl-short", {}], ["chatcmpl-", {}], ["chat", {}], ["chatcmpl-chat", { extend_fields: { requestId: "req-1" } }], ["x", { extend_fields: { traceId: "trace-1" } }], ["x", { extend_fields: { requestId: "", traceId: "trace-2" } }], ["x", { extend_fields: {} }], [undefined, {}], [null, { extend_fields: { requestId: "req-2" } }], ["gen-chatcmpl-12345678", {}], ["1234567", {}], ["12345678", {}], ["😀😀😀😀", {}]].map(([id, extra], index) => [`message id ${index} ${JSON.stringify(id)}`, {}, [{ ...(id === undefined ? {} : { id }), model: "m", choices: [{ index: 0, delta: { content: "x" } }], ...extra }]]),
  ["model missing", {}, [{ id: "chatcmpl-abc12345", choices: [{ index: 0, delta: { content: "x" } }] }]],
  ["model empty", {}, [{ id: "chatcmpl-abc12345", model: "", choices: [{ index: 0, delta: { content: "x" } }] }]],
  ["reasoning then text", {}, [think("Let me "), think("think."), say("Answer"), stopWithUsage()]],
  ["reasoning then text thinking on", { requestedThinking: true }, [think("Let me think."), say("Answer"), stopWithUsage()]],
  ["reasoning then text thinking off", { requestedThinking: false }, [think("Let me think."), say("Answer"), stopWithUsage()]],
  ["reasoning only", {}, [think("Only thought"), stopWithUsage()]],
  ["reasoning only thinking on", { requestedThinking: true }, [think("Only thought"), stopWithUsage()]],
  ["reasoning only thinking off", { requestedThinking: false }, [think("Only "), think("thought"), stopWithUsage()]],
  ["reasoning only thinking off with tool", { requestedThinking: false }, [think("plan"), tool(0, { id: "call_1", ...fn("lookup", "{}") }), stopWithUsage("tool_calls")]],
  ["reasoning after text thinking off", { requestedThinking: false }, [say("Answer"), think("afterthought"), stopWithUsage()]],
  ["text then reasoning then text", {}, [say("One"), think("hmm"), say("Two"), stopWithUsage()]],
  ["reasoning and content in one delta", {}, [chunk({ reasoning_content: "r", content: "c" }), stopWithUsage()]],
  ["reasoning alias", {}, [chunk({ reasoning: "via alias" }), say("x"), stopWithUsage()]],
  ["reasoning content empty falls to alias", {}, [chunk({ reasoning_content: "", reasoning: "alias" }), stopWithUsage()]],
  ["reasoning details", {}, [chunk({ reasoning_details: [{ text: "one " }, { content: "two" }, { text: "", content: " three" }, null, "s", { text: 5 }, { data: "enc" }] }), say("x"), stopWithUsage()]],
  ["reasoning details empty", {}, [chunk({ reasoning_details: [] }), chunk({ reasoning_details: [{ data: "x" }] }), say("x"), stopWithUsage()]],
  ["reasoning details ignored beside reasoning", {}, [chunk({ reasoning: "r", reasoning_details: [{ text: "d" }] }), stopWithUsage()]],
  ["reasoning not a string", {}, [chunk({ reasoning_content: { a: 1 }, reasoning_details: [{ text: "d" }] }), say("x"), stopWithUsage()]],
  ["reasoning placeholder", {}, [think("(prior reasoning summary unavailable)"), think("  (prior reasoning summary unavailable)\n"), say("x"), stopWithUsage()]],
  ["content placeholder", {}, [say("(prior reasoning summary unavailable)"), say(" (prior reasoning summary unavailable) "), say("a (prior reasoning summary unavailable) b"), stopWithUsage()]],
  ["content placeholder only", {}, [say("(prior reasoning summary unavailable)"), stopWithUsage()]],
  ["content not a string", {}, [chunk({ content: null }), chunk({ content: 0 }), say("x"), stopWithUsage()]],
  ["tool call", {}, [tool(0, { id: "call_1", type: "function", ...fn("get_weather", "") }), tool(0, fn(undefined, '{"ci')), tool(0, fn(undefined, 'ty":"Rio"}')), stopWithUsage("tool_calls")]],
  ["text then tool call", {}, [say("Checking"), tool(0, { id: "call_1", ...fn("get_weather", '{"city":"Rio"}') }), stopWithUsage("tool_calls")]],
  ["reasoning then tool call", {}, [think("plan"), tool(0, { id: "call_1", ...fn("get_weather", "{}") }), stopWithUsage("tool_calls")]],
  ["parallel tool calls", {}, [tool(0, { id: "call_a", ...fn("first", "") }), tool(1, { id: "call_b", ...fn("second", "") }), tool(0, fn(undefined, '{"a":1}')), tool(1, fn(undefined, '{"b":2}')), stopWithUsage("tool_calls")]],
  ["tool calls in one delta", {}, [chunk({ tool_calls: [{ index: 0, id: "call_a", ...fn("first", "{}") }, { index: 1, id: "call_b", ...fn("second", "{}") }] }), stopWithUsage("tool_calls")]],
  ["tool call without index", {}, [chunk({ tool_calls: [{ id: "call_a", ...fn("first", '{"a"') }] }), chunk({ tool_calls: [{ ...fn(undefined, ":1}") }] }), chunk({ tool_calls: [{ index: null, ...fn(undefined, " ") }] }), stopWithUsage("tool_calls")]],
  ["tool call name after id", {}, [tool(0, { id: "call_1" }), tool(0, fn("late_name")), tool(0, fn(undefined, '{"x":1}')), stopWithUsage("tool_calls")]],
  ["tool call arguments before name", {}, [tool(0, { id: "call_1" }), tool(0, fn(undefined, '{"x":')), tool(0, fn("too_late", "1}")), stopWithUsage("tool_calls")]],
  ["tool call empty arguments before name", {}, [tool(0, { id: "call_1", ...fn(undefined, "") }), tool(0, fn("too_late", "{}")), stopWithUsage("tool_calls")]],
  ["tool call id only", {}, [tool(0, { id: "call_1" }), stopWithUsage("tool_calls")]],
  ["tool call null arguments", {}, [tool(0, { id: "call_1", ...fn("named", null) }), tool(1, { id: "call_2", function: { arguments: null } }), stopWithUsage("tool_calls")]],
  ["tool call without id is ignored", {}, [tool(0, fn("orphan", "{}")), tool(1, { id: "", ...fn("empty_id", "{}") }), say("x"), stopWithUsage()]],
  ["tool call id repeated", {}, [tool(0, { id: "call_1", ...fn("first", '{"a"') }), tool(0, { id: "call_other", ...fn("renamed", ":1}") }), stopWithUsage("tool_calls")]],
  ["tool ids sanitised", {}, [tool(0, { id: "call:1/x y", ...fn("a", "{}") }), tool(1, { id: "functions.b:0", ...fn("b", "{}") }), tool(2, { id: "é😀", ...fn("c", "{}") }), stopWithUsage("tool_calls")]],
  ["tool arguments snapshots", {}, [tool(0, { id: "call_1", ...fn("snap", '{"a"') }), tool(0, fn(undefined, '{"a"')), tool(0, fn(undefined, '{"a":1')), tool(0, fn(undefined, '{"a":1}')), tool(0, fn(undefined, '{"a":1}')), stopWithUsage("tool_calls")]],
  ["tool arguments repeated characters", {}, [tool(0, { id: "call_1", ...fn("bash", '{"command":"ls -l') }), tool(0, fn(undefined, "l")), tool(0, fn(undefined, 'l"}')), stopWithUsage("tool_calls")]],
  ["tool arguments as an object", {}, [tool(0, { id: "call_1", ...fn("obj", { city: "Rio" }) }), tool(1, { id: "call_2", ...fn("arr", [1, 2]) }), tool(2, { id: "call_3", ...fn("num", 5) }), tool(3, { id: "call_4", ...fn("flag", true) }), stopWithUsage("tool_calls")]],
  ["tool name prefix stripped", {}, [tool(0, { id: "call_1", ...fn("proxy_bash", "{}") }), tool(1, { id: "call_2", ...fn("proxy_custom", "{}") }), tool(2, { id: "call_3", ...fn("proxy_", "{}") }), stopWithUsage("tool_calls")]],
  ["tool names restored", {}, [tool(0, { id: "c0", ...fn("bash", "{}") }), tool(1, { id: "c1", ...fn("Bash", "{}") }), tool(2, { id: "c2", ...fn("todowrite", "{}") }), tool(3, { id: "c3", ...fn("my_tool", "{}") }), tool(4, { id: "c4", ...fn("WEBFETCH", "{}") }), stopWithUsage("tool_calls")]],
  ["tool names with a map", { toolNameMap: [["mcp_srv_tool", "mcp__srv__tool"], ["my_tool", "My-Tool"], ["same", "same"], ["bash", "Shell"]] }, [tool(0, { id: "c0", ...fn("mcp_srv_tool", "{}") }), tool(1, { id: "c1", ...fn("MY_TOOL", "{}") }), tool(2, { id: "c2", ...fn("same", "{}") }), tool(3, { id: "c3", ...fn("bash", "{}") }), tool(4, { id: "c4", ...fn("read", "{}") }), tool(5, { id: "c5", ...fn("shell", "{}") }), stopWithUsage("tool_calls")]],
  ["read shim", {}, [tool(0, { id: "call_1", ...fn("Read", '{"file_path":"a.txt","limit":2599') }), tool(0, fn(undefined, '9999,"offset":-3,"pages":"1-2"}')), stopWithUsage("tool_calls")]],
  ...[['{"file_path":"a.pdf","pages":"1-2","limit":"100","offset":"-5"}', "read"], ['{"file_path":"A.PDF","pages":"3"}', "READ"], ['{"file_path":"a.pdf","pages":"1-"}', "Read"], ['{"file_path":"a.pdf","pages":2}', "Read"], ['{"file_path":5,"pages":"1"}', "Read"], ['{"limit":0,"offset":0}', "Read"], ['{"limit":2000,"offset":7}', "Read"], ['{"limit":2001}', "Read"], ['{"limit":"25999999999999999"}', "Read"], ['{"limit":"12a","offset":"1.5"}', "Read"], ['{"limit":-1}', "Read"], ['{"limit":1.5,"offset":-0.5}', "Read"], ["[1,2]", "Read"], ['"text"', "Read"], ["null", "Read"], ["{broken", "Read"], ["", "Read"]].map(([args, name], index) => [`read shim ${index} ${args}`, {}, [tool(0, { id: "call_1", ...fn(name, args) }), stopWithUsage("tool_calls")]]),
  ["read shim name arrives late", {}, [tool(0, { id: "call_1" }), tool(0, fn("Read", '{"limit":5000}')), stopWithUsage("tool_calls")]],
  ["read shim after start is not applied", {}, [tool(0, { id: "call_1", ...fn(undefined, '{"limit":') }), tool(0, fn("Read", "5000}")), stopWithUsage("tool_calls")]],
  ...[['{"functionalChanges":{},"findings":""}', "submit_pr_review"], ['{"functionalChanges":"[1,2]","findings":"{\\"a\\":1}"}', "Submit_PR_Review"], ['{"functionalChanges":["x"],"findings":"not json","other":1}', "submit_pr_review"], ['{"findings":null}', "submit_pr_review"], ["{}", "submit_pr_review"], ["7", "submit_pr_review"]].map(([args, name], index) => [`review shim ${index} ${args}`, {}, [tool(0, { id: "call_1", ...fn(name, args) }), stopWithUsage("tool_calls")]]),
  ...["stop", "length", "tool_calls", "content_filter", "function_call", "end_turn", "MALFORMED_FUNCTION_CALL", "unexpected_tool_call", "finish_reason_unspecified", "OTHER", "language", "no_image", "safety", "weird"].map((finish) => [`finish ${finish}`, {}, [say("x"), stopWithUsage(finish)]]),
  ["markdown backtick held", {}, textStream("Use `", "ls` now")],
  ["markdown double backtick held", {}, textStream("Use ``", "a`b`` now")],
  ["markdown partial code word held", {}, textStream("Run `gi", "t status` please")],
  ["markdown closing backtick not held", {}, textStream("Run `git", "` then")],
  ["markdown closing run in next chunk", {}, textStream("Run `git status", "` then", " `more")],
  ["markdown backtick after word", {}, textStream("it's`", " odd")],
  ["markdown fence info held", {}, textStream("Code:\n```py", "thon\nprint(1)\n```", "\nDone")],
  ["markdown plain fence not held", {}, textStream("Code:\n```", "\nprint(1)\n", "```\n", "After `x")],
  ["markdown inside fence", {}, textStream("```js\nconst a = `t", "pl`;\n``", "`\nend **")],
  ["markdown fence closing with indent", {}, textStream("```\ncode\n   ```", "\ntext `a")],
  ["markdown fence long", {}, textStream("````md\n```inner\n", "````\n", "after `b")],
  ["markdown fence indented four", {}, textStream("    ```not a fence\n", "plain `c")],
  ["markdown fence opening with backtick in info", {}, textStream("```a`b", " still `d")],
  ["markdown bold held", {}, textStream("This is **", "bold** text")],
  ["markdown emphasis variants", {}, textStream("a *", "b* c ***", "d*** e ****", " f")],
  ["markdown closing bold not held", {}, textStream("**bold**", " after")],
  ["markdown star after word", {}, textStream("2*", "3 and x **")],
  ["markdown escaped backtick", {}, textStream("literal \\`", " and \\\\`", "code` end")],
  ["markdown trailing backslash across chunks", {}, textStream("literal \\", "` not code `x")],
  ["markdown long held suffix", {}, textStream("```" + "x".repeat(29), "y\n", "```" + "x".repeat(30), "z\n")],
  ["markdown held text flushed at finish", {}, [say("ends with `"), stopWithUsage()]],
  ["markdown only held text", {}, [say("**"), stopWithUsage()]],
  ["markdown held text before tool call", {}, [say("calling `"), tool(0, { id: "call_1", ...fn("lookup", "{}") }), stopWithUsage("tool_calls")]],
  ["markdown held text before reasoning", {}, [say("first `"), think("hmm"), say("second"), stopWithUsage()]],
  ["markdown held after closed block", {}, [say("a"), think("r"), say("`"), stopWithUsage()]],
  ["markdown unicode", {}, textStream("é `", "ü` 😀 **", "ñ**")],
  ["markdown newlines and tabs", {}, textStream("a\r\n\t```", "x\n", "  ```y\n", "z\n  ```\n", "`q")],
  ["invoke block", {}, [say('Let me check.\n<invoke name="Bash">\n<parameter name="command">ls -la</parameter>\n<parameter name="timeout"> 5 </parameter>\n</invoke>\nDone.'), stopWithUsage()]],
  ["invoke block split across chunks", {}, [say('Run <invoke name="Read"><parameter name="file_'), say('path">a.txt</parameter>'), say("</invoke> ok"), stopWithUsage()]],
  ["invoke never closed", {}, [say('before <invoke name="Bash"><parameter name="command">ls'), stopWithUsage()]],
  ["two invoke blocks", {}, [say('<invoke name="a"><parameter name="x">1</parameter></invoke><invoke name="b"></invoke>tail'), stopWithUsage("stop")]],
  ["invoke with attributes and no parameters", {}, [say('<invoke  name="tool" >\n<parameter name="k" type="string">v\nw</parameter><parameter name="k">again</parameter>junk</invoke>'), stopWithUsage()]],
  ["invoke restored name and map", { toolNameMap: [["my_tool", "My-Tool"]] }, [say('<invoke name="bash"></invoke><invoke name="my_tool"></invoke>'), stopWithUsage()]],
  ["invoke beside real tool call", {}, [say('<invoke name="a"></invoke>'), tool(0, { id: "call_1", ...fn("real", "{}") }), stopWithUsage("tool_calls")]],
  ["invoke after text closes the block", {}, [say("intro "), say('<invoke name="a"></invoke>'), say("outro"), stopWithUsage()]],
  ["tool_call tag", {}, [say('<tool_call>{"name":"lookup","arguments":{"q":"x","n":2}}</tool_call>'), stopWithUsage()]],
  ["tool_call tag variants", {}, [say('a<tool_call> {"tool_name":"t1","args":"{\\"k\\":1}"} </tool_call>b<tool_call>{"name":"t2","parameters":[1]}</tool_call>c<tool_call>{"name":"t3"}</tool_call>d'), stopWithUsage()]],
  ["tool_call tag unreadable", {}, [say('a<tool_call>not json</tool_call>b<tool_call>null</tool_call>c<tool_call>{"name":"t","arguments":"{bad"}</tool_call>d'), stopWithUsage()]],
  ["tool_call tag dropped", {}, [say('a<tool_call>5</tool_call>b<tool_call>{"arguments":{}}</tool_call>c<tool_call>[1]</tool_call>d<tool_call>"s"</tool_call>e'), stopWithUsage()]],
  ["tool_call tag split", {}, [say('x <tool_call>{"name":"lo'), say('okup","arguments":{}}'), say("</tool_call> y"), stopWithUsage()]],
  ["tool_call text form", {}, [say('I will call.\nTOOL_CALL lookup: {"q":"a}b","nested":{"k":"\\"}"}} trailing'), stopWithUsage()]],
  ["tool_call text form split", {}, [say('TOOL_CALL  search_1:  {"q":'), say('"x"}'), say(" done"), stopWithUsage()]],
  ["tool_call text form unreadable", {}, [say("TOOL_CALL bad: {not json} after"), stopWithUsage()]],
  ["tool_call text form without json", {}, [say("TOOL_CALL x: no braces here"), say(" more"), stopWithUsage()]],
  ["tool_call text form stray brace", {}, [say('TOOL_CALL x: } {"a":1} tail'), stopWithUsage()]],
  ["mixed text tool calls in order", {}, [say('TOOL_CALL a: {"n":1} mid <tool_call>{"name":"b"}</tool_call> <invoke name="c"></invoke> end'), stopWithUsage()]],
  ["text tool call then markdown", {}, [say('<invoke name="a"></invoke>`'), say("code` x"), stopWithUsage()]],
  ["text tool call consumes whole delta", {}, [say("a `x"), say('<invoke name="a"></invoke>'), say("y` b"), stopWithUsage()]],
  ["claude code tool turn", { requestedThinking: true }, [chunk({ role: "assistant", content: null, reasoning_content: "I should " }), think("list files."), chunk({ content: "Listing the directory." }), tool(0, { id: "call_abc", type: "function", ...fn("bash", "") }), tool(0, fn(undefined, '{"command":')), tool(0, fn(undefined, '"ls -la"}')), stop("tool_calls"), usageChunk({ prompt_tokens: 1200, completion_tokens: 45, total_tokens: 1245, prompt_tokens_details: { cached_tokens: 1000 }, completion_tokens_details: { reasoning_tokens: 12 } }), null]],
];

const baseState = () => ({ messageId: null, model: null, textBlockStarted: false, thinkingBlockStarted: false, inThinkingBlock: false, currentBlockIndex: null, toolCalls: new Map(), finishReason: null, finishReasonSent: false, usage: null, contentBlockIndex: -1 });
const copy = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));

const request = requestCases.map(([name, model, body, stream, credentials, directive]) => {
  process.env.OMNIROUTE_SYSTEM_INSTRUCTION_APPEND = directive ?? "";
  let result;
  try {
    result = copy(claudeToOpenAIRequest(model, copy(body), stream, credentials));
  } catch (error) {
    throw new Error(`request case "${name}" throws: ${error.message}`);
  }
  return { name, model, body, stream, directive, preserveCacheControl: credentials?._preserveCacheControl === true, ensureUserTurn: credentials?._ensureUserTurn === true, responsesTarget: credentials?._targetFormat === "openai-responses", out: result };
});

const response = wholeCases.map(([name, body, toolNameMap, requestedThinking]) => {
  const entry = { name, body, toolNames: toolNameMap ?? [], thinking: requestedThinking ?? null };
  try {
    entry.out = copy(convertOpenAINonStreamingToClaude(copy(body), toolNameMap ? new Map(toolNameMap) : null, requestedThinking));
  } catch {
    entry.throws = true;
  }
  return entry;
});

const stream = streamCases.map(([name, options, chunks]) => {
  process.env.OMNIROUTE_SYSTEM_INSTRUCTION_APPEND = options.directive ?? "";
  process.env.OMNIROUTE_STRIP_SYSTEM_PREAMBLE = options.stripSystem ? "1" : "";
  const state = baseState();
  if ("requestedThinking" in options) state.requestedThinking = options.requestedThinking;
  if (options.toolNameMap) state.toolNameMap = new Map(options.toolNameMap);
  const outs = chunks.map((item, index) => {
    try {
      return copy(openaiToClaudeResponse(copy(item), state)) ?? [];
    } catch (error) {
      throw new Error(`stream case "${name}" chunk ${index} throws: ${error.message}`);
    }
  });
  return { name, directive: options.directive, stripSystem: options.stripSystem, thinking: "requestedThinking" in options ? options.requestedThinking : null, toolNames: options.toolNameMap ?? [], chunks, outs, finishReason: state.finishReason ?? null };
});

const nvidia = ["get_weather", "internal.lookup", "📚.search", "x".repeat(65)].map((name) => {
  const body = {
    tools: [{ ...weather, name }],
    messages: [user("hi"), assistant([toolUse("call_1", name, {})]), user([toolResult("call_1", "ok")])],
    tool_choice: { type: "tool", name },
  };
  const chat = claudeToOpenAIRequest("m", copy(body), false, null);
  const aliases = [...normalizeOpenAIToolNames(chat, 64)];
  return { name, body, chat, aliases };
});
// stream.ts wraps the pure translator. Replay its real usage injection and
// empty-response guards without importing the store or using a network stream.
const streamLayer = read("open-sse/utils/stream.ts");
const tracking = read("open-sse/utils/usageTracking.ts");
const emit = streamLayer.indexOf("  const emitTranslatedClientItem =");
const from = streamLayer.indexOf("    const isFinishChunk =", emit);
const until = streamLayer.indexOf("    const output = formatSSE(itemSanitized", from);
const emptyMessage = streamLayer.match(/const msg = "(Claude returned an empty response [^"]+)"/)?.[1];
const schemaRatio = tracking.match(/const CHARS_PER_TOKEN_SCHEMA = \d+;/)?.[0];
if (emit < 0 || from < 0 || until < 0 || !emptyMessage || !schemaRatio) {
  throw new Error("Messages delivery contract changed");
}
const { deliver } = await import(write("delivery.ts", [
  'import { FORMATS } from "' + root + 'open-sse/translator/formats.ts";',
  'import { buildErrorBody } from "' + root + 'open-sse/utils/error.ts";',
  'import { shouldAbortEmptyClaudeStream } from "' + root + 'open-sse/utils/streamClaudeEmptyBody.ts";',
  'import { getReadableReasoningValue, getUnsupportedReasoningValue } from "' + root + 'open-sse/utils/reasoningFields.ts";',
  schemaRatio,
  "const getBufferTokens = () => 0;", // hidden context margin, filtered from the wire
  ...["addBufferToUsage", "filterUsageForFormat", "hasValidUsage", "estimateTokenCount",
     "estimateInputTokens", "estimateOutputTokens", "formatUsage", "estimateUsage"]
    .map((name) => cut(tracking, name)),
  ...["createClaudeEmptyResponseLifecycle", "getClaudeEventType", "isClaudeEventPayload",
     "updateClaudeEmptyResponseLifecycle", "hasClaudeAssistantLifecycle",
     "shouldInjectClaudeEmptyResponseBeforeCurrentEvent"]
    .map((name) => cut(streamLayer, name)),
  "export function deliver(body, chunks, state, translate) {",
  "const sourceFormat = FORMATS.CLAUDE, controller = null, timing = { withTps: value => value };",
  "const claudeEmptyResponseLifecycle = createClaudeEmptyResponseLifecycle(), events = [];",
  "let totalContentLength = 0, translateForwardedUsage = false, aborted = false;",
  "const emitClaudeEmptyStreamErrorAndAbort = () => { aborted = true;",
  "  events.push({ type: 'error', error: buildErrorBody(502, " + JSON.stringify(emptyMessage) + ").error }); };",
  "const emit = itemSanitized => {",
  streamLayer.slice(from, until),
  "events.push(itemSanitized); };",
  "for (const chunk of [...chunks, null]) {",
  "  const delta = chunk?.choices?.[0]?.delta;",
  "  totalContentLength += (delta?.content || '').length + getReadableReasoningValue(delta).length;",
  "  if (!delta?.reasoning_content) totalContentLength += getUnsupportedReasoningValue(delta).length;",
  "  for (const event of translate(chunk, state) || []) { emit(event); if (aborted) return events; }",
  "}",
  "if (shouldAbortEmptyClaudeStream(claudeEmptyResponseLifecycle, chunks.length > 0)) emitClaudeEmptyStreamErrorAndAbort();",
  "return events; }",
].join("\n")));
const delivery = [
  ["zero bytes", []],
  ["role and EOF", [chunk({ role: "assistant" })]],
  ["empty finish", [chunk({ role: "assistant", content: "" }), stopWithUsage()]],
  ["missing usage", [say("Hello 🌐"), say("!"), stop()]],
  ["zero usage with tools and CJK", [say("您好"), think("你好"), stop("stop", { usage: { prompt_tokens: 0, completion_tokens: 0 } })], { tools: [weather] }],
  ["late usage", [say("hello"), stop(), usageChunk(usage)]],
  ["partial usage", [say("hello"), stop("stop", { usage: { prompt_tokens: 7 } })]],
  ["tool only", [tool(0, { id: "call_1", ...fn("lookup", "{}") }), stop("tool_calls")]],
  ["reasoning only", [think("thinking"), stop()]],
  ["CJK mixed with emoji", [say("考え中 🐈 🐈"), stop()]],
].map(([name, chunks, extra = {}]) => {
  const body = { stream: true, model: "chat", messages: [user("你好 👋 hiThere")], ...extra };
  const state = { ...baseState(), requestedThinking: false };
  return { name, body, chunks, events: deliver(body, copy(chunks), state, openaiToClaudeResponse) };
});
writeFileSync(out, `${JSON.stringify({ now: NOW, request, response, stream, nvidia, delivery })}\n`);
console.log(`messages-client: ${request.length} request, ${response.length} response, ${stream.length} stream, ${nvidia.length} NVIDIA, ${delivery.length} delivery cases`);
