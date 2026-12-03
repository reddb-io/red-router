// Oracle for rust/red-routerd/src/responses_client_translation.rs and
// responses_client_stream.rs: an OpenAI Responses client served through the
// OpenAI Chat hub. Four sections:
//   request - openaiResponsesToOpenAIRequest (Responses request -> Chat request)
//   tokens  - the token-field step of sanitizeChatRequestBody for a Chat target
//   answer  - sanitizeResponsesApiResponse on a Chat completion plus the
//             custom-tool and namespace restore of nonStreamingClientTranslate
//   stream  - openaiToOpenAIResponsesResponse fed chunk by chunk
//   tags    - shouldParseTextualReasoningTags, the routes whose think tags are reasoning
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { webcrypto } from "node:crypto";

Date.now = () => 1_700_000_000_000;
webcrypto.randomUUID = () => "00000000-0000-4000-8000-000000000000";
if (globalThis.crypto) globalThis.crypto.randomUUID = webcrypto.randomUUID;
console.warn = () => {};

const base = process.argv[2];
const at = (path) => `${base}/${path}`;
const read = (path) => readFileSync(fileURLToPath(at(path)), "utf8");
const { openaiResponsesToOpenAIRequest } = await import(at("open-sse/translator/request/openai-responses.ts"));
const { collectResponsesCustomToolNames } = await import(at("open-sse/translator/request/openai-responses/additionalTools.ts"));
const { openaiToOpenAIResponsesResponse } = await import(at("open-sse/translator/response/openai-responses.ts"));
const { sanitizeChatRequestBody } = await import(at("open-sse/handlers/chatCore/sanitization.ts"));
const { shouldParseTextualReasoningTags } = await import(at("open-sse/handlers/responseSanitizer.ts"));

// translator/index.ts and nonStreamingClientTranslate.ts import the whole
// application; take the two pieces this oracle needs from their source text.
function slice(source, from, to, label) {
  const start = source.indexOf(from);
  const end = source.indexOf(to, start + from.length);
  if (start < 0 || end < 0) throw new Error(`slice markers not found: ${label}`);
  return source.slice(start, end);
}
const stateSlice = resolve(process.cwd(), "responses-client-state-slice.ts");
writeFileSync(stateSlice, `import { FORMATS } from "${at("open-sse/translator/formats.ts")}";
${slice(read("open-sse/translator/index.ts"), "export function initState", "// Initialize all translators", "initState")}`);
const { initState } = await import(pathToFileURL(stateSlice).href);

const answerOpen = "  if (clientResponseFormat === FORMATS.OPENAI_RESPONSES) {";
const answerBody = slice(read("open-sse/handlers/chatCore/nonStreamingClientTranslate.ts"), answerOpen, "  } else if (clientResponseFormat === FORMATS.OPENAI) {", "client answer").slice(answerOpen.length);
const answerSlice = resolve(process.cwd(), "responses-client-answer-slice.ts");
writeFileSync(answerSlice, `import { sanitizeResponsesApiResponse } from "${at("open-sse/handlers/responseSanitizer.ts")}";
import { resolveRequestToolIdentity } from "${at("open-sse/translator/response/openai-responses/requestToolIdentity.ts")}";
import { plaintextCollaborationFields } from "${at("open-sse/translator/response/openai-responses/collaborationPlaintextMarker.ts")}";
export function clientAnswer(translatedResponse: any, customToolNames: any, requestToolIdentityMap: any) {
  {${answerBody}
  }
  return translatedResponse;
}`);
const { clientAnswer } = await import(pathToFileURL(answerSlice).href);

const plain = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));
const user = (text) => ({ type: "message", role: "user", content: [{ type: "input_text", text }] });
const fn = (name, extra = {}) => ({ type: "function", name, description: `${name} tool`, parameters: { type: "object", properties: { q: { type: "string" } } }, ...extra });

// ---------------------------------------------------------------- request
const requestCases = [
  ["no input returns the body", "gpt-x", { model: "gpt-x", messages: [{ role: "user", content: "hi" }], instructions: "kept" }],
  ["string input", "gpt-x", { model: "gpt-x", input: "hello", instructions: "be brief", stream: true }],
  ["empty instructions", "gpt-x", { input: "hello", instructions: "" }],
  ["non-string instructions", "gpt-x", { input: "hello", instructions: 5 }],
  ["null input", "gpt-x", { input: null }],
  ["empty list input", "gpt-x", { input: [] }],
  ["object input", "gpt-x", { input: { role: "user", content: "solo" } }],
  ["bare strings and loose items", "gpt-x", { input: ["one", { text: "two" }, { content: "three" }, { content: [{ type: "input_text", text: "four" }] }, { role: "user", content: "five" }, { role: "developer", content: [{ type: "input_text", text: "six" }] }] }],
  ["message parts", "gpt-x", { input: [{ type: "message", role: "user", content: [
    { type: "input_text", text: "t" }, { type: "input_text" }, { type: "output_text", text: "o" }, { type: "refusal", refusal: "no" },
    { type: "input_image", image_url: "http://x/a.png" }, { type: "input_image", image_url: "http://x/b.png", detail: "high" }, { type: "input_image", image_url: { url: "obj" }, detail: null },
    { type: "input_file", file_data: "d", filename: "f.pdf" }, { type: "input_file", file_id: "id1", file_url: "http://f" }, { type: "input_file" },
    { type: "weird", v: 1 }, "bare", 7, null,
  ] }] }],
  ["message without content", "gpt-x", { input: [{ type: "message", role: "user" }, { type: "message", role: "assistant" }, { type: "message", role: "user", content: null }] }],
  ["system and developer roles", "gpt-x", { instructions: "top", input: [{ type: "message", role: "system", content: "sys" }, { type: "message", role: "developer", content: "dev" }, user("q")] }],
  ["assistant turns merge", "gpt-x", { input: [user("q"),
    { type: "message", role: "assistant", content: [{ type: "output_text", text: "a1" }] },
    { type: "message", role: "assistant", content: [{ type: "output_text", text: "a2" }] },
    { type: "message", role: "assistant", content: "a3" },
    user("next") ] }],
  ["assistant content after null content", "gpt-x", { input: [
    { type: "function_call", call_id: "c1", name: "f", arguments: "{}" },
    { type: "message", role: "assistant", content: [{ type: "output_text", text: "after call" }] },
    { type: "function_call_output", call_id: "c1", output: "done" } ] }],
  ["assistant string then parts", "gpt-x", { input: [{ type: "message", role: "assistant", content: "s" }, { type: "message", role: "assistant", content: [{ type: "output_text", text: "p" }] }, { type: "message", role: "assistant" }] }],
  ["function call round trip", "gpt-x", { input: [user("weather?"),
    { type: "function_call", call_id: "call_1", name: "get_weather", arguments: "{\"city\":\"Paris\"}" },
    { type: "function_call_output", call_id: "call_1", output: "sunny" },
    { type: "message", role: "assistant", content: [{ type: "output_text", text: "It is sunny." }] }, user("thanks") ] }],
  ["parallel function calls", "gpt-x", { input: [user("two"),
    { type: "function_call", call_id: "a", name: "f", arguments: "{}" }, { type: "function_call", call_id: "b", name: "g", arguments: { k: 1 } },
    { type: "function_call_output", call_id: "a", output: "ra" }, { type: "function_call_output", call_id: "b", output: "rb" } ] }],
  ["function call argument shapes", "gpt-x", { input: [
    { type: "function_call", call_id: "n", name: "f" }, { type: "function_call", call_id: "z", name: "f", arguments: null }, { type: "function_call", call_id: "l", name: "f", arguments: [1, "a"] },
    { type: "function_call_output", call_id: "n", output: "1" }, { type: "function_call_output", call_id: "z", output: "2" }, { type: "function_call_output", call_id: "l", output: "3" } ] }],
  ["function call skipped names and ids", "gpt-x", { input: [user("q"),
    { type: "function_call", call_id: "x", name: "  " }, { type: "function_call", call_id: "  ", name: "f" }, { type: "function_call", name: "f" }, { type: "function_call", call_id: "ok", name: " padded " },
    { type: "function_call_output", call_id: "x", output: "orphan x" }, { type: "function_call_output", call_id: "", output: "orphan empty" }, { type: "function_call_output", output: "orphan missing" }, { type: "function_call_output", call_id: "ok", output: "kept" } ] }],
  ["function call namespace", "gpt-x", { input: [
    { type: "function_call", call_id: "c1", namespace: "mcp__srv", name: "search", arguments: "{}" },
    { type: "function_call", call_id: "c2", namespace: "mcp__srv__", name: "open", arguments: "{}" },
    { type: "function_call", call_id: "c3", namespace: "mcp__srv", name: "mcp__other__leaf", arguments: "{}" },
    { type: "function_call", call_id: "c4", namespace: "mcp__a_very_long_namespace_name_that_goes_on_and_on", name: "and_a_leaf_that_is_long_too", arguments: "{}" },
    { type: "function_call_output", call_id: "c1", output: "1" }, { type: "function_call_output", call_id: "c2", output: "2" }, { type: "function_call_output", call_id: "c3", output: "3" }, { type: "function_call_output", call_id: "c4", output: "4" } ] }],
  ["tool output shapes", "gpt-x", { input: [
    { type: "function_call", call_id: "c", name: "f", arguments: "{}" },
    { type: "function_call_output", call_id: "c", output: [{ type: "input_text", text: "t1" }, { type: "output_text", text: "t2" }, { type: "input_text", text: "" }, { type: "input_text" }, { type: "input_image", image_url: "http://i/1.png" }, { type: "input_image", image_url: "http://i/2.png", detail: "low" }, { type: "input_image" }, { k: 1, type: "other" }, [1, "a"], "str", 4, true, null] },
    { type: "function_call", call_id: "d", name: "f", arguments: "{}" },
    { type: "function_call_output", call_id: "d", output: { k: 1 } },
    { type: "function_call", call_id: "e", name: "f", arguments: "{}" },
    { type: "function_call_output", call_id: "e", output: 42 },
    { type: "function_call", call_id: "g", name: "f", arguments: "{}" },
    { type: "function_call_output", call_id: "g", output: null },
    { type: "function_call", call_id: "h", name: "f", arguments: "{}" },
    { type: "function_call_output", call_id: "h" },
    { type: "function_call", call_id: "i", name: "f", arguments: "{}" },
    { type: "function_call_output", call_id: "i", output: [] } ] }],
  ["custom tool call round trip", "gpt-x", { input: [user("patch"),
    { type: "custom_tool_call", call_id: "p1", name: "apply_patch", input: "*** Begin Patch\n*** End Patch" },
    { type: "custom_tool_call_output", call_id: "p1", output: "{\"output\":\"Success\",\"metadata\":{\"exit_code\":0}}" },
    { type: "custom_tool_call", call_id: "p2", name: "apply_patch" },
    { type: "custom_tool_call_output", call_id: "p2", output: "plain text" },
    { type: "custom_tool_call", call_id: "p3", namespace: "mcp__ns", name: "raw", input: "x" },
    { type: "custom_tool_call_output", call_id: "p3", output: "{\"output\":5}" },
    { type: "custom_tool_call", call_id: "p4", name: "  ", input: "skipped" },
    { type: "custom_tool_call", call_id: "p5", name: "apply_patch", input: "y" },
    { type: "custom_tool_call_output", call_id: "p5", output: [{ type: "input_text", text: "{\"output\":\"from parts\"}" }, { type: "input_image", image_url: "http://i/p.png" }] },
    { type: "custom_tool_call", call_id: "p6", name: "apply_patch", input: "z" },
    { type: "custom_tool_call_output", call_id: "p6" } ] }],
  ["role based tool messages", "gpt-x", { input: [
    { role: "user", content: "q" },
    { role: "assistant", content: "calling", tool_calls: [{ id: " t1 ", function: { name: " lookup ", arguments: "{\"a\":1}" } }, { id: "t2", function: { name: "other", arguments: { b: 2 } } }, { id: "t3", function: { name: "noargs" } }, { id: "", function: { name: "noid" } }, { id: "t5", function: {} }, "junk"] },
    { role: "tool", tool_call_id: "t1", content: "r1" },
    { role: "tool", tool_call_id: "t2", content: [{ type: "input_text", text: "r2" }, { type: "input_image", image_url: "http://i/t.png" }] },
    { role: "tool", tool_call_id: "nope", content: "orphan" },
    { role: "tool", content: "no id" },
    { role: "assistant", content: "second", tool_calls: [{ id: "t9", function: { name: "again", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "t9", content: { k: 1 } } ] }],
  ["agent message items", "gpt-x", { input: [user("q"),
    { type: "agent_message", content: "from agent" }, { role: "agent_message", text: "by role" },
    { type: "agent_message", content: [{ type: "output_text", text: "p1" }, "p2", { type: "text", text: "p3" }] },
    { type: "agent_message", content: [{ type: "encrypted_content", encrypted_content: "zzz" }] },
    { type: "agent_message", content: "   " }, { type: "agent_message", content: [{ type: "image", x: 1 }] }, user("after") ] }],
  ["reasoning dropped by default", "gpt-x", { input: [user("q"), { type: "reasoning", content: [{ type: "reasoning_text", text: "plain thought" }], summary: [{ type: "summary_text", text: "sum" }] }, { type: "message", role: "assistant", content: [{ type: "output_text", text: "a" }] }] }],
  ["reasoning replay before assistant", "deepseek-reasoner", { input: [user("q"), { type: "reasoning", content: [{ type: "reasoning_text", text: "thought 1" }, { type: "reasoning_text", text: " " }, { type: "reasoning_text", text: "thought 2" }] }, { type: "message", role: "assistant", content: [{ type: "output_text", text: "a" }] }, user("more")] }, { preserve: true }],
  ["reasoning replay before tool call", "deepseek-reasoner", { input: [user("q"), { type: "reasoning", content: [{ type: "reasoning_text", text: "why call" }] }, { type: "function_call", call_id: "c", name: "f", arguments: "{}" }, { type: "function_call_output", call_id: "c", output: "r" }] }, { preserve: true }],
  ["reasoning replay after assistant", "deepseek-reasoner", { input: [user("q"), { type: "message", role: "assistant", content: [{ type: "output_text", text: "a" }] }, { type: "reasoning", content: [{ type: "reasoning_text", text: "late 1" }] }, { type: "reasoning", content: [{ type: "reasoning_text", text: "late 2" }] }] }, { preserve: true }],
  ["reasoning replay flushed by user turn", "deepseek-reasoner", { input: [user("q"), { type: "reasoning", content: [{ type: "reasoning_text", text: "dangling" }] }, user("next"), { type: "reasoning", content: [{ type: "reasoning_text", text: "tail" }] }] }, { preserve: true }],
  ["reasoning replay custom tool and merge", "deepseek-reasoner", { input: [{ type: "reasoning", content: [{ type: "reasoning_text", text: "r1" }] }, { type: "reasoning", content: [{ type: "reasoning_text", text: "r2" }] }, { type: "custom_tool_call", call_id: "p", name: "apply_patch", input: "i" }, { type: "custom_tool_call_output", call_id: "p", output: "ok" }, { type: "reasoning", content: [{ type: "reasoning_text", text: "r3" }] }, { type: "message", role: "assistant", content: "x", tool_calls: [{ id: "t", function: { name: "n", arguments: "{}" } }] }, { role: "tool", tool_call_id: "t", content: "ok" }] }, { preserve: true }],
  ["reasoning opaque only", "deepseek-reasoner", { input: [user("q"), { type: "reasoning", encrypted_content: "opaque", summary: [{ type: "summary_text", text: "display" }] }, { type: "message", role: "assistant", content: "a" }] }, { preserve: true }],
  ["skipped metadata items", "gpt-x", { input: [user("q"), { type: "tool_search_call", id: "ts" }, { type: "tool_search_result", id: "tr" }, { type: "web_search_call", id: "ws" }, { type: "additional_tools", tools: [] }] }],
  ["unsupported input item", "gpt-x", { input: [user("q"), { type: "computer_call", id: "x" }] }],
  ["unsupported untyped item", "gpt-x", { input: [{ id: "only" }] }],
  ["unsupported non-object item", "gpt-x", { input: [5] }],
  ["item_reference is unsupported", "gpt-x", { input: [{ type: "item_reference", id: "rs_1" }] }],
  ["tools flat functions", "gpt-x", { input: "q", tools: [fn("alpha", { strict: true }), { type: "function", name: "beta" }, { type: "function", name: "gamma", parameters: null, strict: false }], tool_choice: "auto", parallel_tool_calls: true }],
  ["tools chat shape passes", "gpt-x", { input: "q", tools: [{ type: "function", function: { name: "chat_shape", parameters: { type: "object" } } }, { function: { name: "untyped" } }] }],
  ["tools hosted and built-in", "gpt-x", { input: "q", tools: [
    { type: "web_search" }, { type: "web_search_20250305", name: "web_search", max_uses: 3 }, { type: "web_search_preview" }, { type: "x_search" }, { type: "tool_search", execution: "client" }, { type: "tool_search", name: "find_tools", description: "custom search", parameters: { type: "object", properties: {} } },
    { type: "image_generation" }, { type: "image_generation_2", size: "1024" }, { type: "local_shell" }, { type: "command", name: "run_it", description: "cli" }, { type: "command" }, { name: "typeless", parameters: { type: "object" } }, { name: "  " }, {}, "junk" ] }],
  ["tools custom", "gpt-x", { input: "q", tools: [{ type: "custom", name: "apply_patch", description: "patch", format: { type: "grammar" } }, { type: "custom", name: "strict_one", strict: true }, { type: "custom" }] }],
  ["tools namespace", "gpt-x", { input: "q", tools: [
    { type: "namespace", name: "mcp__srv", description: "server", tools: [{ type: "function", name: "search", description: "find", parameters: { type: "object", properties: { q: {} } }, strict: true }, { name: "legacy", input_schema: { type: "object", required: ["a"] } }, { name: "bare" }, { type: "custom", name: "raw" }, { name: "" }, "junk"] },
    { type: "namespace", name: "mcp__other__", tools: [{ name: "search" }, { name: "mcp__x__qualified" }] },
    { type: "namespace", name: "", tools: [{ name: "anon_leaf" }] }, { type: "namespace", name: "mcp__empty" }, fn("top") ] }],
  ["tools additional items merge", "gpt-x", { input: [user("q"),
    { type: "additional_tools", tools: [fn("extra"), fn("alpha", { description: "shadowed" }), { type: "namespace", name: "mcp__srv", tools: [{ name: "added" }, { name: "search", description: "dup" }, { name: "alpha" }] }, { type: "web_search" }] },
    { type: "additional_tools", tools: [{ type: "namespace", name: "mcp__late", tools: [{ name: "x" }] }, { type: "web_search" }] }, { type: "additional_tools" } ],
    tools: [fn("alpha"), { type: "namespace", name: "mcp__srv", tools: [{ name: "search" }, { name: "extra" }] }] }],
  ["tools only in additional items", "gpt-x", { input: [user("q"), { type: "additional_tools", tools: [fn("only_extra")], content: "ignored" }] }],
  ["tools empty and non-array", "gpt-x", { input: "q", tools: [], tool_choice: "auto" }],
  ["tools non-array kept", "gpt-x", { input: "q", tools: "nope", tool_choice: "none" }],
  ["tool_choice neutral without tools", "gpt-x", { input: "q", tool_choice: "none" }],
  ["tool_choice required without tools", "gpt-x", { input: "q", tool_choice: "required" }],
  ["tool_choice only hosted tools left", "gpt-x", { input: "q", tools: [{ type: "image_generation" }, { type: "x_search" }], tool_choice: "auto" }],
  ["unsupported tool type", "gpt-x", { input: "q", tools: [fn("ok"), { type: "file_search", vector_store_ids: ["v"] }] }],
  ["unsupported tool type computer", "gpt-x", { input: "q", tools: [{ type: "computer_use_preview" }] }],
  ["unsupported tool in additional item", "gpt-x", { input: [user("q"), { type: "additional_tools", tools: [{ type: "mcp", server_label: "s" }] }] }],
  ["tool_choice function", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "function", name: "alpha" } }],
  ["tool_choice chat shape", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "function", function: { name: "alpha" } } }],
  ["tool_choice function without name", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "function" } }],
  ["tool_choice custom", "gpt-x", { input: "q", tools: [{ type: "custom", name: "apply_patch" }], tool_choice: { type: "custom", name: "apply_patch" } }],
  ["tool_choice custom with function", "gpt-x", { input: "q", tools: [{ type: "custom", name: "apply_patch" }], tool_choice: { type: "custom", name: "apply_patch", function: { name: "x" } } }],
  ["tool_choice custom without name", "gpt-x", { input: "q", tool_choice: { type: "custom" } }],
  ["tool_choice local_shell", "gpt-x", { input: "q", tools: [{ type: "local_shell" }], tool_choice: { type: "local_shell" } }],
  ["tool_choice typeless object", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { name: "alpha" } }],
  ["tool_choice array ignored", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: ["x"] }],
  ["tool_choice hosted type", "gpt-x", { input: "q", tools: [{ type: "web_search" }], tool_choice: { type: "web_search_preview" } }],
  ["tool_choice file_search", "gpt-x", { input: "q", tool_choice: { type: "file_search" } }],
  ["allowed_tools auto", "gpt-x", { input: "q", tools: [fn("alpha"), fn("beta"), fn("gamma")], tool_choice: { type: "allowed_tools", mode: "auto", tools: [{ type: "function", name: "gamma" }, { type: "function", name: " alpha " }] } }],
  ["allowed_tools required", "gpt-x", { input: "q", tools: [fn("alpha"), fn("beta")], tool_choice: { type: "allowed_tools", mode: "required", tools: [{ type: "function", name: "beta" }] } }],
  ["allowed_tools bad mode", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", mode: "none", tools: [{ type: "function", name: "alpha" }] } }],
  ["allowed_tools missing mode", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", tools: [{ type: "function", name: "alpha" }] } }],
  ["allowed_tools empty list", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", mode: "auto", tools: [] } }],
  ["allowed_tools no list", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", mode: "auto" } }],
  ["allowed_tools hosted descriptor", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", mode: "auto", tools: [{ type: "web_search" }] } }],
  ["allowed_tools nameless descriptor", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", mode: "auto", tools: [{ type: "function", name: "  " }] } }],
  ["allowed_tools typeless descriptor", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", mode: "auto", tools: [{ name: "alpha" }] } }],
  ["allowed_tools unavailable", "gpt-x", { input: "q", tools: [fn("alpha")], tool_choice: { type: "allowed_tools", mode: "auto", tools: [{ type: "function", name: "zeta" }, { type: "function", name: "alpha" }, { type: "function", name: "eta" }] } }],
  ["allowed_tools without tools", "gpt-x", { input: "q", tool_choice: { type: "allowed_tools", mode: "auto", tools: [{ type: "function", name: "alpha" }] } }],
  ["text json_schema", "gpt-x", { input: "q", text: { format: { type: "json_schema", name: "shape", schema: { type: "object" }, description: "d", strict: true } } }],
  ["text json_schema defaults", "gpt-x", { input: "q", text: { format: { type: "json_schema", schema: null } } }],
  ["text json_schema without schema", "gpt-x", { input: "q", text: { format: { type: "json_schema", name: "n" } } }],
  ["text json_object", "gpt-x", { input: "q", text: { format: { type: "json_object" } } }],
  ["text plain", "gpt-x", { input: "q", text: { format: { type: "text" } }, response_format: { type: "kept" } }],
  ["text not an object", "gpt-x", { input: "q", text: "nope" }],
  ["verbosity other destination", "gpt-x", { input: "q", text: { verbosity: "LOW" }, prompt_cache_key: "k" }, { provider: "nvidia" }],
  ["verbosity openai destination", "gpt-x", { input: "q", text: { verbosity: "High", format: { type: "json_object" } }, prompt_cache_key: "k" }, { provider: "openai" }],
  ["verbosity codex destination", "gpt-x", { input: "q", text: { verbosity: "medium" }, prompt_cache_key: "k" }, { provider: "codex" }],
  ["verbosity invalid", "gpt-x", { input: "q", text: { verbosity: "loud" } }, { provider: "openai" }],
  ["verbosity no destination", "gpt-x", { input: "q", text: { verbosity: "low" }, prompt_cache_key: "k" }],
  ["reasoning effort", "gpt-x", { input: "q", reasoning: { effort: "High", summary: "auto" } }],
  ["reasoning effort max other model", "gpt-4o", { input: "q", reasoning: { effort: "max" } }],
  ["reasoning effort max native model", "gpt-5.6-sol", { input: "q", reasoning: { effort: "max" } }],
  ["reasoning effort max model from body", null, { model: "codex/gpt-6-astra", input: "q", reasoning: { effort: "MAX" } }],
  ["reasoning effort kept when present", "gpt-x", { input: "q", reasoning: { effort: "low" }, reasoning_effort: "high" }],
  ["reasoning without effort", "gpt-x", { input: "q", reasoning: { summary: "detailed" } }],
  ["reasoning effort not a string", "gpt-x", { input: "q", reasoning: { effort: 3 } }],
  ["reasoning null and array", "gpt-x", { input: "q", reasoning: null }],
  ["reasoning array", "gpt-x", { input: "q", reasoning: ["x"] }],
  ["copilot summary marker", "gpt-x", { input: "q", reasoning: { effort: "medium", summary: "auto" } }, { copilot: true }],
  ["copilot summary off", "gpt-x", { input: "q", reasoning: { summary: "None" } }, { copilot: true }],
  ["copilot summary disabled", "gpt-x", { input: "q", reasoning: { summary: "disabled" } }, { copilot: true }],
  ["copilot summary missing", "gpt-x", { input: "q", reasoning: { effort: "low" } }, { copilot: true }],
  ["store without account flag", "gpt-x", { input: "q", store: true }],
  ["store with account flag", "gpt-x", { input: "q", store: false }, { store: true }],
  ["store flag without store", "gpt-x", { input: "q" }, { store: true }],
  ["store null with account flag", "gpt-x", { input: "q", store: null }, { store: true }],
  ["background true", "gpt-x", { input: "q", background: true }, { provider: "openai" }],
  ["background false", "gpt-x", { input: "q", background: false }],
  ["responses-only fields stripped", "gpt-x", { input: "q", include: ["reasoning.encrypted_content"], safety_identifier: "s", client_metadata: { a: 1 }, truncation: "auto", max_tool_calls: 3, conversation: "conv_1", prompt_cache_options: { x: 1 }, prompt_cache_retention: "24h" }],
  ["kept fields", "gpt-x", { model: "gpt-x", input: "q", stream: false, max_output_tokens: 256, temperature: 0.2, top_p: 0.9, previous_response_id: "resp_1", metadata: { k: "v" }, user: "u", service_tier: "flex", parallel_tool_calls: false, top_logprobs: 2, n: 1, stop: ["x"] }],
  ["plain string content for aihorde model", "aihorde/aphrodite", { input: [user("only text"), { type: "message", role: "user", content: [{ type: "input_text", text: "a" }, { type: "input_image", image_url: "http://i" }] }, { type: "message", role: "user", content: "already" }, { type: "message", role: "user", content: [{ type: "input_image", image_url: "http://j" }] }], instructions: "sys" }],
  ["plain string content for aihorde id", "aihorde", { input: "hello" }],
  ["array content for other providers", "openai/gpt-x", { input: "hello" }],
  ["array content for aihorde suffix", "x/aihorde", { input: "hello" }],
  ["codex turn", "gpt-5.5", {
    model: "gpt-5.5", instructions: "You are Codex.", stream: true, store: false, include: ["reasoning.encrypted_content"], prompt_cache_key: "sess-1", parallel_tool_calls: false, tool_choice: "auto",
    reasoning: { effort: "medium", summary: "auto" }, text: { verbosity: "medium" }, client_metadata: { x: "y" },
    tools: [{ type: "function", name: "shell", description: "Runs a shell command", strict: false, parameters: { type: "object", properties: { command: { type: "array", items: { type: "string" } } }, required: ["command"] } }, { type: "custom", name: "apply_patch", description: "Apply a patch", format: { type: "grammar", syntax: "lark", definition: "start: x" } }, { type: "web_search" }, { type: "image_generation" }, { type: "tool_search", execution: "client" },
      { type: "namespace", name: "mcp__codex_apps__linear", description: "Linear", tools: [{ type: "function", name: "_search", description: "Search issues", strict: false, parameters: { type: "object", properties: { query: { type: "string" } } } }] },
      { type: "namespace", name: "collaboration", tools: [{ name: "spawn_agent", parameters: { type: "object" } }] }],
    input: [
      { type: "message", role: "developer", content: [{ type: "input_text", text: "<permissions>" }] },
      { type: "message", role: "user", content: [{ type: "input_text", text: "fix the bug" }] },
      { type: "reasoning", id: "rs_1", summary: [{ type: "summary_text", text: "thinking" }], encrypted_content: "gAAA" },
      { type: "message", role: "assistant", content: [{ type: "output_text", text: "Looking." }] },
      { type: "function_call", call_id: "call_a", name: "shell", arguments: "{\"command\":[\"ls\"]}" },
      { type: "function_call_output", call_id: "call_a", output: "{\"output\":\"a.rs\\n\",\"metadata\":{\"exit_code\":0}}" },
      { type: "function_call", call_id: "call_b", namespace: "mcp__codex_apps__linear", name: "_search", arguments: "{\"query\":\"bug\"}" },
      { type: "function_call_output", call_id: "call_b", output: [{ type: "input_text", text: "ISSUE-1" }] },
      { type: "custom_tool_call", call_id: "call_c", name: "apply_patch", input: "*** Begin Patch\n*** End Patch\n" },
      { type: "custom_tool_call_output", call_id: "call_c", output: "{\"output\":\"Done\",\"metadata\":{}}" },
      { type: "message", role: "user", content: [{ type: "input_text", text: "now run tests" }, { type: "input_image", image_url: "data:image/png;base64,AAAA" }] },
    ] }, { provider: "deepseek" }],
];
const request = requestCases.map(([name, model, body, opts = {}]) => {
  const credentials = { provider: opts.provider, providerSpecificData: { openaiStoreEnabled: !!opts.store } };
  if (opts.preserve) credentials._preserveReasoningContent = true;
  if (opts.copilot) credentials._copilotClient = true;
  const row = { name, model, body, options: { provider: opts.provider ?? null, store: !!opts.store, preserve: !!opts.preserve, copilot: !!opts.copilot } };
  row.custom_tools = [...collectResponsesCustomToolNames(body.tools, Array.isArray(body.input) ? body.input : [])].sort();
  try {
    const result = openaiResponsesToOpenAIRequest(model, structuredClone(body), true, credentials);
    row.expected = plain(result);
    const identities = result?._namespaceToolIdentityMap;
    row.identities = identities instanceof Map ? Object.fromEntries(identities) : {};
  } catch (error) {
    row.error = { message: error.message, status: error.statusCode ?? null, type: error.errorType ?? null };
  }
  return row;
});

// ----------------------------------------------------------------- tokens
const tokenCases = [
  {}, { max_output_tokens: 100 }, { max_output_tokens: 100, max_tokens: 50 }, { max_output_tokens: 100, max_completion_tokens: 70 },
  { max_tokens: 50 }, { max_output_tokens: null }, { max_output_tokens: 0, max_tokens: null }, { max_output_tokens: "12" },
];
const tokens = tokenCases.map((body) => [body, plain(sanitizeChatRequestBody(structuredClone(body), "openai-responses", "openai"))]);

// ----------------------------------------------------------------- answer
const chat = (message, extra = {}) => ({ id: "chatcmpl-1", object: "chat.completion", created: 1_690_000_000, model: "m-1", choices: [{ index: 0, message: { role: "assistant", ...message }, finish_reason: "stop" }], ...extra });
const call = (id, name, args) => ({ id, type: "function", function: { name, arguments: args } });
const answerCases = [
  ["text", chat({ content: "Hello." }, { usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 } })],
  ["resp id kept", chat({ content: "x" }, { id: "resp_abc" })],
  ["missing id", (() => { const body = chat({ content: "x" }); delete body.id; return body; })()],
  ["numeric id", chat({ content: "x" }, { id: 42 })],
  ["empty id", chat({ content: "x" }, { id: "" })],
  ["missing created and model", (() => { const body = chat({ content: "x" }); delete body.created; delete body.model; return body; })()],
  ["created not a number", chat({ content: "x" }, { created: "soon", model: "" })],
  ["empty choices", { id: "c", choices: [] }],
  ["choice not an object", { id: "c", choices: ["x"] }],
  ["message missing", { id: "c", choices: [{ index: 0, finish_reason: "stop" }] }],
  ["empty content", chat({ content: "" })],
  ["null content", chat({ content: null })],
  ["role other", chat({ role: "model", content: "x" })],
  ["reasoning_content and text", chat({ content: "Answer", reasoning_content: "Because." })],
  ["reasoning string and text", chat({ content: "Answer", reasoning: "Alias." })],
  ["reasoning object ignored", chat({ content: "Answer", reasoning: { effort: "low" } })],
  ["reasoning only", chat({ content: "", reasoning_content: "Only thought." })],
  ["reasoning with tool call", chat({ content: null, reasoning_content: "Need a tool.", tool_calls: [call("call_1", "get_weather", "{\"city\":\"Paris\"}")] })],
  ["tool calls only", chat({ content: null, tool_calls: [call("call_1", "get_weather", "{\"city\":\"Paris\"}"), call("call_2", "get_time", "{}")] })],
  ["tool calls with text", chat({ content: "Calling.", tool_calls: [call("call_1", "f", "{}")] })],
  ["tool call shapes", chat({ content: null, tool_calls: [{ function: { name: "noid", arguments: "{}" } }, { id: "", function: { arguments: "{}" } }, { id: "c3", function: { name: "obj", arguments: { a: 1 } } }, { id: "c4", function: { name: "nul", arguments: null } }, { id: "c5", function: { name: "empty", arguments: "" } }, { id: "c6" }, "junk", { id: "c8", function: { name: "zw", arguments: "{\"w\":\"o‍pencode ​x﻿\"}" } }] })],
  ["empty tool calls array", chat({ content: "", tool_calls: [] })],
  ["legacy function_call", { id: "c", created: 1, model: "m", choices: [{ id: "choice_7", message: { role: "assistant", content: null, function_call: { name: "old", arguments: "{\"a\":1}" } } }] }],
  ["legacy function_call without choice id", { id: "c", created: 1, model: "m", choices: [{ message: { role: "assistant", content: null, function_call: { name: "old", arguments: "{}" } } }] }],
  ["content parts", chat({ content: [{ type: "text", text: "a" }, { type: "output_text", text: "b", annotations: [{ type: "url_citation" }] }, { text: "typeless" }, { type: "", text: "empty type" }, "bare", { type: "image_url", image_url: { url: "http://i" } }, { type: "text" }, 5, null] })],
  ["content empty array", chat({ content: [] })],
  ["content number", chat({ content: 7 })],
  ["content cleanup", chat({ content: "Line one\n\n\n\nLine two (prior reasoning summary unavailable) end to=functions.shell {\"command\":[\"ls\",{\"a\":\"}\"}]} tail" })],
  ["content placeholder only", chat({ content: "(prior reasoning summary unavailable)" })],
  ["content envelope without json", chat({ content: "before to=functions.shell after" })],
  ["content envelope unbalanced", chat({ content: "keep this to=multi_tool_use.parallel {\"tool_uses\":[" })],
  ["content envelope bare name", chat({ content: "A to=browser {\"q\":\"x\"}\n\n\n\nB" })],
  ["content zero width", chat({ content: "o‍pencode and ​zero ‌ می‌روم a‍" })],
  ["usage chat details", chat({ content: "x" }, { usage: { prompt_tokens: 100, completion_tokens: 20, total_tokens: 120, prompt_tokens_details: { cached_tokens: 40 }, completion_tokens_details: { reasoning_tokens: 7 }, x_extra: 1, service_tier: "default" } })],
  ["usage responses shape", chat({ content: "x" }, { usage: { input_tokens: 9, output_tokens: 3, input_tokens_details: { cached_tokens: 2 }, output_tokens_details: { reasoning_tokens: 1 }, prompt_tokens: 99, completion_tokens: 98 } })],
  ["usage deepseek cache hit", chat({ content: "x" }, { usage: { prompt_tokens: 50, completion_tokens: 5, prompt_cache_hit_tokens: 30, prompt_cache_miss_tokens: 20 } })],
  ["usage cache read flat", chat({ content: "x" }, { usage: { prompt_tokens: 50, completion_tokens: 5, cache_read_input_tokens: 12, cache_creation_input_tokens: 8 } })],
  ["usage cache read zero", chat({ content: "x" }, { usage: { prompt_tokens: 50, completion_tokens: 5, cache_read_input_tokens: 0 } })],
  ["usage cached flat", chat({ content: "x" }, { usage: { prompt_tokens: 50, completion_tokens: 5, cached_tokens: 11, reasoning_tokens: 4 } })],
  ["usage details win", chat({ content: "x" }, { usage: { prompt_tokens: 50, completion_tokens: 5, prompt_tokens_details: { cached_tokens: 3, cache_creation_tokens: 2 }, prompt_cache_hit_tokens: 30, cache_read_input_tokens: 12, cached_tokens: 11, cache_creation_input_tokens: 8, completion_tokens_details: { reasoning_tokens: 6 }, reasoning_tokens: 4 } })],
  ["usage extras kept", chat({ content: "x" }, { usage: { prompt_tokens: 1, completion_tokens: 2, estimated: true, cost_in_usd_ticks: 5, server_side_tool_usage_details: { web_search_calls: 1 }, server_side_tool_usage: { a: 1 } } })],
  ["usage total missing", chat({ content: "x" }, { usage: { prompt_tokens: 4, completion_tokens: 6 } })],
  ["usage empty", chat({ content: "x" }, { usage: {} })],
  ["usage non numbers", chat({ content: "x" }, { usage: { prompt_tokens: "4", completion_tokens: null, total_tokens: "x" } })],
  ["usage not an object", chat({ content: "x" }, { usage: "none" })],
  ["usage null", chat({ content: "x" }, { usage: null })],
  ["custom tool restored", chat({ content: null, tool_calls: [call("call_p", "apply_patch", "{\"input\":\"*** Begin Patch\"}"), call("call_q", "apply_patch", "not json"), call("call_r", "apply_patch", "{\"input\":5}"), call("call_s", "shell", "{\"input\":\"kept\"}")] }), { custom: ["apply_patch"] }],
  ["custom tool in namespace", chat({ content: null, tool_calls: [call("call_p", "mcp__ns__raw", "{\"input\":\"x\"}")] }), { custom: ["mcp__ns__raw"], identities: { mcp__ns__raw: { namespace: "mcp__ns", name: "raw" } } }],
  ["namespace identity restored", chat({ content: null, tool_calls: [call("c1", "mcp__srv__search", "{}"), call("c2", "mcp__srv.search", "{}"), call("c3", "mcp__unlisted__x", "{}"), call("c4", "plain", "{}")] }), { identities: { mcp__srv__search: { namespace: "mcp__srv", name: "search" } } }],
  ["namespace split fallback", chat({ content: null, tool_calls: [call("c1", "mcp__srv__search", "{}"), call("c2", "other__thing", "{}"), call("c3", "mcp__", "{}")] })],
  ["collaboration marker", chat({ content: null, tool_calls: [call("c1", "collaboration__spawn_agent", "{}"), call("c2", "collaboration__close_agent", "{}")] }), { identities: { collaboration__spawn_agent: { namespace: "collaboration", name: "spawn_agent" }, collaboration__close_agent: { namespace: "collaboration", name: "close_agent" } } }],
  ["alias table is not an identity map", chat({ content: null, tool_calls: [call("c1", "shell", "{}")] }), { identities: { shell: "Shell" } }],
];
const answer = answerCases.map(([name, body, opts = {}]) => {
  const input = plain(body);
  const identities = opts.identities ? new Map(Object.entries(opts.identities)) : null;
  const expected = clientAnswer(structuredClone(input), opts.custom ? new Set(opts.custom) : undefined, identities);
  return { name, body: input, custom_tools: opts.custom ?? [], identities: opts.identities ?? null, expected: plain(expected) };
});

// ----------------------------------------------------------------- stream
const chunk = (delta, extra = {}, top = {}) => ({ id: "chatcmpl-9", object: "chat.completion.chunk", created: 1_690_000_000, model: "m-1", choices: [{ index: 0, delta, finish_reason: null, ...extra }], ...top });
const text = (content) => chunk({ content });
const finish = (reason = "stop", top = {}) => chunk({}, { finish_reason: reason }, top);
const usage = { prompt_tokens: 12, completion_tokens: 8, total_tokens: 20 };
const usageChunk = (value = usage) => ({ id: "chatcmpl-9", object: "chat.completion.chunk", created: 1_690_000_000, model: "m-1", choices: [], usage: value });
const tool = (index, fields) => chunk({ tool_calls: [{ index, ...fields }] });
const open = (index, id, name, args) => tool(index, { id, type: "function", function: { name, ...(args === undefined ? {} : { arguments: args }) } });
const args = (index, value) => tool(index, { function: { arguments: value } });
const DONE = { done: true };
const failure = (value) => ({ __upstream_error: value });
const streamCases = [
  ["text with usage on finish", {}, [chunk({ role: "assistant", content: "" }), text("Hel"), text("lo"), finish("stop", { usage }), DONE, null]],
  ["text then trailing usage", {}, [text("Hi"), finish(), usageChunk(), DONE, null]],
  ["text finish then flush", {}, [text("Hi"), finish(), null]],
  ["text finish then done", {}, [text("Hi"), finish(), DONE]],
  ["no finish then flush fails", {}, [text("partial"), null]],
  ["no finish then done completes", {}, [text("partial"), DONE]],
  ["flush before any chunk", {}, [null]],
  ["done before any chunk", {}, [DONE, null]],
  ["chunk after completion", {}, [text("a"), finish("stop", { usage }), text("late"), usageChunk(), null]],
  ["usage before finish", {}, [chunk({ content: "a" }, {}, { usage }), finish()]],
  ["usage chunk without finish", {}, [text("a"), usageChunk(), text("b"), finish()]],
  ["role only then finish", {}, [chunk({ role: "assistant" }), finish("stop", { usage })]],
  ["empty choices no usage", {}, [{ id: "chatcmpl-9", choices: [] }, { id: "chatcmpl-9" }, text("a"), finish("stop", { usage })]],
  ["numeric and missing ids", {}, [chunk({ content: "a" }, {}, { id: 77 }), finish("stop", { usage })]],
  ["missing id keeps the default", {}, [chunk({ content: "a" }, {}, { id: undefined, model: undefined }), finish("stop", { usage })]],
  ["model trimmed and first wins", {}, [chunk({ content: "a" }, {}, { model: "  spaced-model " }), chunk({ content: "b" }, {}, { model: "other" }), finish("stop", { usage })]],
  ["model blank then real", {}, [chunk({ content: "a" }, {}, { model: "  " }), chunk({ content: "b" }, {}, { model: "late-model" }), finish("stop", { usage })]],
  ["choice index one", {}, [chunk({ content: "x" }, { index: 1 }), chunk({ content: "y" }, { index: 1 }), chunk({}, { index: 1, finish_reason: "stop" }, { usage })]],
  ["two choices expected", { expected_choices: 2 }, [chunk({ content: "a" }, { index: 0 }), chunk({ content: "b" }, { index: 1 }), chunk({}, { index: 0, finish_reason: "stop" }), chunk({}, { index: 1, finish_reason: "stop" }), usageChunk()]],
  ["two choices one finished then flush", { expected_choices: 2 }, [chunk({ content: "a" }, { index: 0 }), chunk({}, { index: 0, finish_reason: "stop" }), null]],
  ["finish length", {}, [text("cut"), finish("length", { usage })]],
  ["finish content_filter", {}, [text("cut"), finish("content_filter", { usage })]],
  ["finish pause_turn", {}, [text("wait"), finish("pause_turn", { usage })]],
  ["finish tool_calls without calls", {}, [text("x"), finish("tool_calls", { usage })]],
  ["reasoning_content then text", {}, [chunk({ reasoning_content: "Let me " }), chunk({ reasoning_content: "think." }), text("Answer"), finish("stop", { usage })]],
  ["reasoning alias field", {}, [chunk({ reasoning: "alias thought" }), text("Answer"), finish("stop", { usage })]],
  ["reasoning only then finish", {}, [chunk({ reasoning_content: "only" }), finish("stop", { usage })]],
  ["reasoning and content same chunk", {}, [chunk({ reasoning_content: "r", content: "c" }), finish("stop", { usage })]],
  ["reasoning after text", {}, [text("first"), chunk({ reasoning_content: "late thought" }), text("second"), finish("stop", { usage })]],
  ["reasoning placeholder ignored", {}, [chunk({ reasoning_content: "(prior reasoning summary unavailable)" }), chunk({ content: " (prior reasoning summary unavailable) " }), chunk({ content: "real (prior reasoning summary unavailable) text" }), finish("stop", { usage })]],
  ["reasoning on choice one", {}, [chunk({ reasoning_content: "r" }, { index: 1 }), chunk({ content: "c" }, { index: 1 }), chunk({}, { index: 1, finish_reason: "stop" }, { usage })]],
  ["reasoning then tool call", {}, [chunk({ reasoning_content: "need tool" }), open(0, "call_1", "f", "{}"), finish("tool_calls", { usage })]],
  ["reasoning text and tool call", {}, [chunk({ reasoning_content: "plan" }), text("Calling."), open(0, "call_1", "f", "{\"a\":1}"), finish("tool_calls", { usage })]],
  ["think tags parsed for tag models", {}, [chunk({ content: "<think>step one" }, {}, { model: "deepseek-r1" }), text(" step two"), text("done</think>The answer"), text(" is 4."), finish("stop", { usage })]],
  ["think tags in one chunk", {}, [chunk({ content: "<think>quick</think>Answer" }, {}, { model: "qwq-32b" }), finish("stop", { usage })]],
  ["think tags open then tool call chunk", {}, [chunk({ content: "<think>thinking", tool_calls: [{ index: 0, id: "call_1", function: { name: "f", arguments: "{}" } }] }, {}, { model: "deepseek-r1" }), text("</think>"), open(0, "call_1", "f", "{}"), finish("tool_calls", { usage })]],
  ["think close without open", {}, [chunk({ content: "stray</think>text" }, {}, { model: "deepseek-r1" }), finish("stop", { usage })]],
  ["think tags twice", {}, [chunk({ content: "<think>a</think>b" }, {}, { model: "deepseek-r1" }), text("<think>c</think>d"), finish("stop", { usage })]],
  ["think tags with reasoning field", {}, [chunk({ reasoning_content: "native" }, {}, { model: "deepseek-r1" }), text("<think>more"), text("</think>out"), finish("stop", { usage })]],
  ["think tags not parsed for other models", {}, [chunk({ content: "<think>visible</think>text" }), finish("stop", { usage })]],
  ["think tags model detected late", {}, [chunk({ content: "<think>a" }, {}, { model: undefined }), chunk({ content: "b</think>c" }, {}, { model: "minimax-m3" }), finish("stop", { usage })]],
  ["tool call streamed", {}, [open(0, "call_1", "get_weather", ""), args(0, "{\"city\":"), args(0, "\"Paris\"}"), finish("tool_calls"), usageChunk(), DONE]],
  ["tool call in one chunk", {}, [open(0, "call_1", "get_weather", "{\"city\":\"Paris\"}"), finish("tool_calls", { usage })]],
  ["tool call without arguments", {}, [open(0, "call_1", "noargs"), finish("tool_calls", { usage })]],
  ["two tool calls", {}, [open(0, "call_1", "f", "{\"a\":1}"), open(1, "call_2", "g", "{\"b\""), args(1, ":2}"), finish("tool_calls", { usage })]],
  ["tool calls in one delta", {}, [chunk({ tool_calls: [{ index: 0, id: "call_1", function: { name: "f", arguments: "{}" } }, { index: 1, id: "call_2", function: { name: "g", arguments: "{}" } }] }), finish("tool_calls", { usage })]],
  ["tool call raw indexes with a gap", {}, [open(1, "call_1", "f", "{}"), open(3, "call_2", "g", "{}"), finish("tool_calls", { usage })]],
  ["tool call index missing", {}, [chunk({ tool_calls: [{ id: "call_1", function: { name: "f", arguments: "{\"a\":" } }] }), chunk({ tool_calls: [{ function: { arguments: "1}" } }] }), finish("tool_calls", { usage })]],
  ["text preamble then tool call", {}, [text("Let me check."), open(0, "call_1", "f", "{}"), finish("tool_calls", { usage })]],
  ["text after tool call is re-homed", {}, [text("Before."), open(0, "call_1", "f", "{}"), text("After."), text(" More."), finish("tool_calls", { usage })]],
  ["text after tool call without preamble", {}, [open(0, "call_1", "f", "{}"), text("Tail."), finish("tool_calls", { usage })]],
  ["arguments before id and name", {}, [args(0, "{\"early\":"), args(0, "true"), open(0, "call_1", "late", "}"), finish("tool_calls", { usage })]],
  ["name before id", {}, [tool(0, { function: { name: "f" } }), tool(0, { id: "call_1" }), args(0, "{}"), finish("tool_calls", { usage })]],
  ["tool call never identified", {}, [args(0, "{\"x\":1}"), finish("tool_calls", { usage })]],
  ["tool call id without name", {}, [tool(0, { id: "call_1", function: { arguments: "{}" } }), finish("tool_calls", { usage })]],
  ["superseded tool call", {}, [open(0, "call_1", "first", "{\"a\":1}"), open(0, "call_2", "second", "{\"b\":2}"), finish("tool_calls", { usage })]],
  ["same id repeated", {}, [open(0, "call_1", "f", "{\"a\":"), open(0, "call_1", "f", "1}"), finish("tool_calls", { usage })]],
  ["arguments snapshots", {}, [open(0, "call_1", "f", "{\"a\":1"), args(0, "{\"a\":1"), args(0, "{\"a\":1,\"b\":2}"), finish("tool_calls", { usage })]],
  ["arguments object ignored", {}, [open(0, "call_1", "f", { a: 1 }), finish("tool_calls", { usage })]],
  ["arguments raw control characters", {}, [open(0, "call_1", "write", "{\"text\":\"line1\nline"), args(0, "2\tend\r\",\n\"k\":\"a\\"), args(0, "nb\\\\"), args(0, "\"}"), finish("tool_calls", { usage })]],
  ["arguments double escaped tabs", {}, [open(0, "call_1", "write", "{\"text\":\"a\\\\tb\",\"p\":\"c\\td\\\\\\\\x\"}"), finish("tool_calls", { usage })]],
  ["custom tool by name", { custom_tools: ["raw_tool"] }, [open(0, "call_1", "raw_tool", "{\"input\":"), args(0, "\"payload text\"}"), finish("tool_calls", { usage })]],
  ["custom tool non json", { custom_tools: ["raw_tool"] }, [open(0, "call_1", "raw_tool", "just text"), finish("tool_calls", { usage })]],
  ["custom tool input not a string", { custom_tools: ["raw_tool"] }, [open(0, "call_1", "raw_tool", "{\"input\":5}"), finish("tool_calls", { usage })]],
  ["custom tool without arguments", { custom_tools: ["raw_tool"] }, [open(0, "call_1", "raw_tool"), finish("tool_calls", { usage })]],
  ["apply_patch is custom by default", {}, [open(0, "call_1", "apply_patch", "{\"input\":\"*** Begin Patch\\n*** End Patch\"}"), finish("tool_calls", { usage })]],
  ["ApplyPatch casing", {}, [open(0, "call_1", "ApplyPatch", "{\"input\":\"p\"}"), finish("tool_calls", { usage })]],
  ["apply_patch declared as a function", { tool_schemas: ["apply_patch"] }, [open(0, "call_1", "apply_patch", "{\"input\":\"p\"}"), finish("tool_calls", { usage })]],
  ["custom tool buffered before identity", { custom_tools: ["raw_tool"] }, [args(0, "{\"input\":\"x\"}"), open(0, "call_1", "raw_tool"), finish("tool_calls", { usage })]],
  ["custom tool in namespace", { custom_tools: ["mcp__ns__raw"], identities: { mcp__ns__raw: { namespace: "mcp__ns", name: "raw" } } }, [open(0, "call_1", "mcp__ns__raw", "{\"input\":\"x\"}"), finish("tool_calls", { usage })]],
  ["namespace identity restored", { identities: { mcp__srv__search: { namespace: "mcp__srv", name: "search" } } }, [open(0, "call_1", "mcp__srv__search", "{\"q\":1}"), open(1, "call_2", "mcp__srv.search", "{}"), open(2, "call_3", "mcp__unlisted__x", "{}"), finish("tool_calls", { usage })]],
  ["namespace split fallback", {}, [open(0, "call_1", "mcp__srv__search", "{}"), open(1, "call_2", "other__thing", "{}"), finish("tool_calls", { usage })]],
  ["collaboration marker", { identities: { collaboration__spawn_agent: { namespace: "collaboration", name: "spawn_agent" } } }, [open(0, "call_1", "collaboration__spawn_agent", "{\"task\":\"t\"}"), finish("tool_calls", { usage })]],
  ["finish with content and tool call", {}, [chunk({ content: "x", tool_calls: [{ index: 0, id: "call_1", function: { name: "f", arguments: "{}" } }] }, { finish_reason: "tool_calls" }, { usage })]],
  ["open tool call at flush", {}, [open(0, "call_1", "f", "{\"a\""), null]],
  ["open tool call at done", {}, [text("x"), open(0, "call_1", "f", "{\"a\":1}"), DONE]],
  ["error chunk", {}, [{ id: "chatcmpl-9", choices: [], error: { code: 429, message: "Rate limited upstream", metadata: { error_type: "provider_overloaded" } } }, null]],
  ["error chunk after text", {}, [text("partial answer"), { choices: [], error: { code: 503, message: "Provider unavailable" } }, text("ignored? no"), null]],
  ["error chunk string code", {}, [chunk({ reasoning_content: "thinking" }), { error: { code: "context_length_exceeded", message: 5 } }, null]],
  ["error chunk out of range code", {}, [open(0, "call_1", "f", "{"), { choices: [], error: { code: 200, message: "odd" } }, DONE]],
  ["error chunk rate limit default code", {}, [{ choices: [], error: { code: 429 } }, null]],
  ["error chunk ignored when choices present", {}, [chunk({ content: "x" }, {}, { error: { code: 500, message: "inline" } }), finish("stop", { usage })]],
  ["error string ignored", {}, [text("x"), { choices: [], error: "boom" }, finish("stop", { usage })]],
  ["failure injected before flush", {}, [text("partial"), open(0, "call_1", "f", "{}"), failure({ status: 502, message: "Upstream stream ended before a terminal event", type: "server_error", code: "upstream_protocol_error" }), null]],
  ["failure injected with reasoning open", {}, [chunk({ reasoning_content: "thinking" }), failure({ status: 429, message: "slow down", type: "rate_limit_error", code: "rate_limit_exceeded" }), null]],
  ["failure injected after finish", {}, [text("x"), finish(), failure({ status: 500, message: "late", type: "server_error", code: "bad" }), usageChunk()]],
  ["usage chat details", {}, [text("x"), finish("stop", { usage: { prompt_tokens: 100, completion_tokens: 20, prompt_tokens_details: { cached_tokens: 40 }, completion_tokens_details: { reasoning_tokens: 7 } } })]],
  ["usage responses shape", {}, [text("x"), finish("stop", { usage: { input_tokens: 9, output_tokens: 3, total_tokens: 99, input_tokens_details: { cached_tokens: 2, cache_creation_tokens: 1 }, output_tokens_details: { reasoning_tokens: 1 }, prompt_tokens: 50 } })]],
  ["usage cache creation flat", {}, [text("x"), finish("stop", { usage: { prompt_tokens: 10, completion_tokens: 2, cache_creation_input_tokens: 6 } })]],
  ["usage cache write keys", {}, [text("x"), finish("stop", { usage: { prompt_tokens: 10, completion_tokens: 2, prompt_tokens_details: { cache_write_tokens: 4, cached_tokens: 0 }, cache_write_tokens: 9 } })]],
  ["usage cache write flat", {}, [text("x"), finish("stop", { usage: { prompt_tokens: 10, completion_tokens: 2, cache_write_tokens: 9 } })]],
  ["usage empty object", {}, [text("x"), finish("stop", { usage: {} })]],
  ["usage reasoning not a number", {}, [text("x"), finish("stop", { usage: { prompt_tokens: 1, completion_tokens: 1, completion_tokens_details: { reasoning_tokens: "3" } } })]],
  ["usage replaced by later chunk", {}, [chunk({ content: "x" }, {}, { usage: { prompt_tokens: 1, completion_tokens: 1 } }), finish("stop", { usage: { prompt_tokens: 5, completion_tokens: 6 } })]],
  ["usage null on chunks", {}, [chunk({ content: "x" }, {}, { usage: null }), finish("stop", { usage: null }), usageChunk()]],
  ["codex style turn", { custom_tools: ["apply_patch"], tool_schemas: ["shell"], identities: { mcp__codex_apps__linear___search: { namespace: "mcp__codex_apps__linear", name: "_search" } } }, [
    chunk({ role: "assistant", content: "" }), chunk({ reasoning_content: "The user wants " }), chunk({ reasoning_content: "a fix." }), text("I'll look "), text("at the code."),
    open(0, "call_a", "shell", ""), args(0, "{\"command\":[\"ls\""), args(0, ",\"-la\"]}"), open(1, "call_b", "mcp__codex_apps__linear___search", "{\"query\":\"bug\"}"), open(2, "call_c", "apply_patch", "{\"input\":\"*** Begin Patch\\n"), args(2, "*** End Patch\\n\"}"),
    finish("tool_calls"), usageChunk({ prompt_tokens: 1200, completion_tokens: 90, total_tokens: 1290, prompt_tokens_details: { cached_tokens: 1000 }, completion_tokens_details: { reasoning_tokens: 30 } }), DONE, null ]],
];
const stream = streamCases.map(([name, opts, steps]) => {
  const state = initState("openai-responses");
  if (opts.custom_tools) state.customToolNames = new Set(opts.custom_tools);
  if (opts.tool_schemas) state.toolSchemas = new Map(opts.tool_schemas.map((tool) => [tool, { type: "object" }]));
  if (opts.identities) state.requestToolIdentityMap = new Map(Object.entries(opts.identities));
  if (opts.expected_choices) state.expectedChoices = opts.expected_choices;
  const input = plain(steps);
  const events = input.map((step) => {
    if (step && step.__upstream_error) {
      state.upstreamError = step.__upstream_error;
      return [];
    }
    return plain(openaiToOpenAIResponsesResponse(step === null ? null : structuredClone(step), state).map((event) => [event.event, event.data]));
  });
  return { name, options: { custom_tools: opts.custom_tools ?? [], tool_schemas: opts.tool_schemas ?? [], identities: opts.identities ?? null, expected_choices: opts.expected_choices ?? 1 }, steps: input, events, upstream_error: plain(state.upstreamError) };
});

// ------------------------------------------------------------------- tags
const tagCases = [
  ["", "deepseek-r1"], ["", "DeepSeek-R1-Distill-Llama-70B"], ["", "deepseek_r1"], ["", "deepseek/r1"], ["", "deepseek-r10"], ["", "deepseek-reasoner"], ["", "r1-distill-qwen"], ["", "r1distilled"],
  ["", "qwq-32b"], ["", "qwen/qwq"], ["", "myqwq"], ["qwq", "plus"], ["", "qwqx"], ["", "k3"], ["", "kimi-k3-turbo"], ["k3", "model"], ["", "mk3"], ["", "k30"],
  ["", "minimax-m3"], ["", "MiniMax_M3"], ["", "minimaxm3"], ["", "minimax-m35"], ["minimax", "minimax-m3"], ["minimax", "abab7"], ["minimax-cn", "MiniMax-M3"], ["minimax-m3", "chat"], ["minimax", "m3"],
  ["antigravity", "deepseek-r1"], ["agy", "qwq"], ["my-antigravity-x", "k3"], ["", "antigravity/deepseek-r1"], ["", "agy/qwq"], ["openai", "gpt-5"], ["", ""], ["deepseek", "r1"],
];
const tags = tagCases.map(([provider, model]) => [provider, model, shouldParseTextualReasoningTags(provider, model)]);

writeFileSync(process.argv[3], JSON.stringify({ request, tokens, answer, stream, tags }));
console.log("ok", request.length, tokens.length, answer.length, stream.length, tags.length);
