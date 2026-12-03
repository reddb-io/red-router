// Legacy OpenAI chat to Antigravity translation: the Cloud Code envelope
// (openaiToAntigravityRequest, with the thought signatures of the connection
// stored the way an earlier answer stores them) and the whole answer the
// Antigravity executor collects from the Cloud Code SSE (sseCollect.ts,
// assembled as AntigravityExecutor.collectStreamToResponse assembles it).
// Streamed answers go through geminiToOpenAIResponse, which the Gemini oracle
// pins, wrapped chunks included. The clock is fixed. argv[2] is the legacy
// checkout URL, argv[3] the output file.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";

// The request translator reaches the model capability resolver, whose import
// graph ends in packages the oracle does not install; none of them is called.
const missing = new Set(["bcryptjs"]);
registerHooks({
  resolve(specifier, context, next) {
    if (missing.has(specifier)) return { url: "data:text/javascript,export default {};", shortCircuit: true };
    return next(specifier, context);
  },
});

// The legacy persists signatures; a fresh prefix keeps earlier runs out.
const run = `${process.pid}-${Date.now()}`;
Date.now = () => 0;
const root = process.argv[2];
const request = await import(`${root}/open-sse/translator/request/openai-to-gemini.ts`);
const store = await import(`${root}/open-sse/services/geminiThoughtSignatureStore.ts`);
const collector = await import(`${root}/open-sse/executors/antigravity/sseCollect.ts`);

const plain = (value) => JSON.parse(JSON.stringify(value ?? null));
const png = "data:image/png;base64,AAAA";
const user = (content) => ({ role: "user", content });
const weather = {
  type: "function",
  function: {
    name: "get_weather",
    description: "Look up the weather",
    parameters: { type: "object", properties: { city: { type: "string", minLength: 1 } }, required: ["city"] },
  },
};
const call = (id, name, extra = {}) => ({ id, type: "function", function: { name, arguments: "{\"city\":\"Paris\"}" }, ...extra });
const signed = (bytes) => `R${Buffer.from(bytes).toString("base64")}`;
const basicSignature = signed([0x12, 0x00]);
const strictSignature = signed([0x12, 0x02, 0x0a, 0x00]);
const history = (calls, results, tail = [user("thanks")]) => [
  user("weather?"),
  { role: "assistant", content: null, tool_calls: calls },
  ...results.map(([id, content]) => ({ role: "tool", tool_call_id: id, content })),
  ...tail,
];

const gemini = "gemini-2.5-pro";
const claude = "claude-sonnet-4-5";
const requests = [
  ["plain text", gemini, { messages: [user("hi")] }],
  ["provider prefix on the model", "antigravity/gemini-3-pro-preview", { messages: [user("hi")] }],
  ["system text leads the first turn", gemini, { messages: [{ role: "system", content: "be brief" }, { role: "system", content: [{ type: "text", text: "and kind" }] }, user("hi")] }],
  ["system text between turns", gemini, { messages: [user("a"), { role: "assistant", content: "b" }, { role: "system", content: "late rule" }, user("c")] }],
  ["system text with no turn", gemini, { messages: [{ role: "system", content: "rule one" }, { role: "system", content: "rule two" }] }],
  ["one system message alone is a user turn", gemini, { messages: [{ role: "system", content: "only" }] }],
  ["developer messages are dropped", gemini, { messages: [{ role: "developer", content: "dropped" }, user("hi")] }],
  ["no messages", gemini, {}],
  ["history ending on the model", gemini, { messages: [user("a"), { role: "assistant", content: "b" }] }],
  ["history ending on a tool call", gemini, { tools: [weather], messages: [user("weather?"), { role: "assistant", content: "checking", tool_calls: [call("call_1", "get_weather"), call("call_2", "get_weather")] }] }],
  ["generation settings", gemini, { messages: [user("hi")], temperature: 0.2, top_p: 0.9, top_k: 20, stop: "END", max_tokens: 500, seed: 7 }],
  ["sampling defaults", "gemini-2.0-flash", { messages: [user("hi")] }],
  ["null sampling values stay", "gemini-2.0-flash", { messages: [user("hi")], top_p: null, top_k: null, temperature: null }],
  ["stop list and completion tokens", gemini, { messages: [user("hi")], stop: ["a", "b"], max_completion_tokens: 40000 }],
  ["output below the thinking budget is raised", gemini, { messages: [user("hi")], max_tokens: 100, reasoning_effort: "high" }],
  ["output below the default budget", "gemini-2.5-flash", { messages: [user("hi")], max_tokens: 64 }],
  ["null output limits", gemini, { messages: [user("hi")], max_tokens: null, max_completion_tokens: null }],
  ["null max tokens only", gemini, { messages: [user("hi")], max_tokens: null }],
  ...["none", "low", "medium", "high", "auto", "max", "xhigh", "weird"].map((effort) => [`reasoning effort ${effort}`, gemini, { messages: [user("hi")], reasoning_effort: effort }]),
  ["reasoning effort on gemini 3", "gemini-3-pro-preview", { messages: [user("hi")], reasoning_effort: "low" }],
  ["reasoning effort on a capped model", "gemini-3-flash", { messages: [user("hi")], reasoning_effort: "high" }],
  ["thinking budget", gemini, { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 2048 } }],
  ["thinking budget zero", gemini, { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 0 } }],
  ["thinking budget with max tokens", gemini, { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 4096 }, max_tokens: 8000 }],
  ["explicit thinking level", "gemini-3-pro-preview", { messages: [user("hi")], thinking_level: "high" }],
  ["claude without limits", claude, { messages: [user("hi")] }],
  ["claude with max tokens", claude, { messages: [user("hi")], max_tokens: 1000.7 }],
  ["claude above the wrapper cap", claude, { messages: [user("hi")], max_completion_tokens: 64000 }],
  ["claude with an invalid limit", claude, { messages: [user("hi")], max_tokens: 0 }],
  ["claude with reasoning effort", claude, { messages: [user("hi")], reasoning_effort: "high" }],
  ["claude with a thinking budget", "claude-opus-4-5-thinking", { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 20000 } }],
  ["claude with a thinking budget and max tokens", claude, { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 2000 }, max_tokens: 1000 }],
  ["safety settings are sent when given", gemini, { messages: [user("hi")], safetySettings: [{ category: "HARM_CATEGORY_HARASSMENT", threshold: "BLOCK_NONE" }] }],
  ["null safety settings take the defaults", gemini, { messages: [user("hi")], safetySettings: null }],
  ["images audio and files", gemini, { messages: [user([
    { type: "text", text: "look" },
    { type: "image_url", image_url: { url: png } },
    { type: "image_url", image_url: { url: "https://example.com/a.png" } },
    { type: "file", file: { filename: "a.pdf", file_data: "data:application/pdf;base64,JVBE" } },
    { type: "input_audio", input_audio: { data: "UklG", format: "mp3" } },
    { type: "audio_url", audio_url: { url: "data:audio/ogg;base64,T2dn" } },
    { type: "image", source: { type: "base64", media_type: "image/png", data: "iVBO" } },
    { type: "unknown", value: 1 },
  ])] }],
  ["replayed assistant fields", gemini, { messages: [user("q"), { role: "assistant", name: "bot", refusal: null, annotations: [], reasoning_content: "thinking", content: "answer" }, { role: "user", name: "ana", content: "next" }] }],
  ["response format json object", gemini, { messages: [user("hi")], response_format: { type: "json_object" } }],
  ["response format text", gemini, { messages: [user("hi")], response_format: { type: "text" } }],
  ["response format schema", gemini, { messages: [user("hi")], response_format: { type: "json_schema", json_schema: { name: "out", strict: true, schema: { type: "object", additionalProperties: false, properties: { answer: { type: ["string", "null"] } }, required: ["answer"] } } } }],
  ["ignored fields", gemini, { messages: [user("hi")], user: "u", n: 2, metadata: { a: "b" }, frequency_penalty: 0.5, presence_penalty: 0.1, logit_bias: {}, stream: true, stream_options: { include_usage: true }, parallel_tool_calls: false, store: true }],
  ["tools and the default tool config", gemini, { messages: [user("hi")], tools: [weather] }],
  ...["auto", "none", "required", "any", "other", { type: "function", function: { name: "get_weather" } }, { type: "none" }, { type: "any" }, 5].map((choice, index) => [`tool choice ${index}`, gemini, { messages: [user("hi")], tools: [weather], tool_choice: choice }]),
  ["tool choice without tools", gemini, { messages: [user("hi")], tool_choice: "required" }],
  ["tool names lose their namespace", gemini, { messages: history([call("call_1", "server:read-file")], [["call_1", "done"]]), tools: [
    { type: "function", function: { name: "server:read-file", parameters: { type: "object", properties: {} } } },
    { type: "function", function: { name: "Bash" } },
    { type: "function", function: { name: "a:b:c" } },
    { type: "function", function: { name: "x".repeat(70) } },
  ] }],
  ["built in search names are dropped", gemini, { messages: [user("hi")], tools: [weather, { type: "function", function: { name: "web_search", parameters: { type: "object", properties: {} } } }, { type: "function", function: { name: "search_web" } }] }],
  ["only a built in search function", gemini, { messages: [user("hi")], tools: [{ type: "function", function: { name: "google_search", parameters: { type: "object", properties: {} } } }] }],
  ["search tool type", gemini, { messages: [user("hi")], tools: [weather, { type: "web_search" }] }],
  ["tool call round trip without a signature", gemini, { tools: [weather], messages: history([call("call_1", "get_weather")], [["call_1", "sunny"]]) }],
  ["tool call round trip on an older model", "gemini-2.0-flash", { tools: [weather], messages: history([call("call_1", "get_weather")], [["call_1", "sunny"]]) }],
  ["tool call round trip on claude", claude, { tools: [weather], messages: history([call("toolu_1", "get_weather")], [["toolu_1", [{ text: "sunny", type: "text" }]]]) }],
  ["stored signatures", gemini, { tools: [weather], messages: history([call("call_1", "get_weather"), call("call_2", "get_weather")], [["call_1", "sunny"], ["call_2", "rain"]]) }, { signatures: { call_1: "stored-one" } }],
  ["client signature is ignored when enabled", gemini, { messages: history([call("call_1", "get_weather", { thought_signature: basicSignature })], [["call_1", "sunny"]]) }, { signatures: { call_1: "stored-one" } }],
  ["client signature under bypass", gemini, { messages: history([call("call_1", "get_weather", { thought_signature: basicSignature }), call("call_2", "get_weather", { thoughtSignature: "junk" })], [["call_1", "sunny"], ["call_2", "rain"]]) }, { mode: "bypass", signatures: { call_1: "stored-one" } }],
  ["client signature under strict bypass", gemini, { messages: history([call("call_1", "get_weather", { function: { name: "get_weather", arguments: "{}", thoughtSignature: strictSignature } }), call("call_2", "get_weather", { thought_signature: basicSignature })], [["call_1", "sunny"], ["call_2", "rain"]]) }, { mode: "bypass-strict" }],
  ["orphaned tool call is dropped", gemini, { tools: [weather], messages: [user("a"), { role: "assistant", content: "one", tool_calls: [call("gone", "get_weather")] }, user("b"), { role: "tool", tool_call_id: "nobody", content: "stray" }, user("c")] }],
  ["tool result for an unknown call", gemini, { messages: [{ role: "tool", tool_call_id: "missing", content: "value" }, user("hi")] }],
  ["history opening with a tool call", gemini, { tools: [weather], messages: [{ role: "assistant", tool_calls: [call("first", "get_weather")] }, { role: "tool", tool_call_id: "first", content: "sunny" }, user("and now?")] }],
  ["invalid arguments and other call types", gemini, { messages: history([{ id: "call_1", type: "function", function: { name: "get_weather", arguments: "not json" } }, { id: "call_2", type: "custom", function: { name: "ignored", arguments: "{}" } }, { id: "call_3", type: "function", function: { name: "get_weather" } }], [["call_1", "a"], ["call_3", "c"]]) }],
];

const requestCases = requests.map(([name, model, body, replay], index) => {
  // Each case has its own signature namespace, as each connection has.
  const namespace = `${run}-request${index}`;
  const signatures = replay?.signatures ?? {};
  const mode = replay?.mode ?? "enabled";
  for (const [id, signature] of Object.entries(signatures)) store.storeGeminiThoughtSignature(`${namespace}:${id}`, signature);
  store.setGeminiThoughtSignatureMode(mode);
  const output = request.openaiToAntigravityRequest(model, structuredClone(body), false, { projectId: "project-1", connectionId: "connection-1", _signatureNamespace: namespace });
  const names = output._toolNameMap instanceof Map ? [...output._toolNameMap.entries()] : [];
  const sent = plain(output);
  delete sent._toolNameMap;
  // Generated per request; the session id comes from the account key.
  delete sent.requestId;
  delete sent.request.sessionId;
  return { name, model, body: plain(body), signatures, mode, output: sent, names };
});
store.setGeminiThoughtSignatureMode("enabled");

const frame = (response, extra = {}) => `data: ${JSON.stringify({ response, ...extra })}\n\n`;
const parts = (list, extra = {}) => ({ candidates: [{ content: { role: "model", parts: list }, ...extra }] });
const usage = { promptTokenCount: 10, candidatesTokenCount: 5, totalTokenCount: 22, thoughtsTokenCount: 7 };
const answers = [
  ["text", frame({ responseId: "r", ...parts([{ text: "Hel" }]) }) + frame({ ...parts([{ text: "lo" }], { finishReason: "STOP" }), usageMetadata: usage })],
  ["thoughts are not content", frame({ ...parts([{ thought: true, text: "pondering" }, { text: "answer" }], { finishReason: "STOP" }), usageMetadata: usage })],
  ["native tool calls", frame(parts([{ text: "checking" }, { thoughtSignature: "sig", functionCall: { name: "get_weather", args: { city: "Paris" } } }, { functionCall: { id: "toolu_native", name: "get_weather" } }], { finishReason: "STOP" }))],
  ["tool call only", frame({ ...parts([{ functionCall: { name: "get_weather", args: { city: "o‍pencode" } } }], { finishReason: "STOP" }), usageMetadata: { promptTokenCount: 3, candidatesTokenCount: 2, totalTokenCount: 5 } })],
  ["textual tool call", frame(parts([{ text: "[Tool call: lookup]\nArguments: {\"q\":\"x\"}" }], { finishReason: "STOP" }))],
  ["textual tool call after prose", frame(parts([{ text: "Let me look.\n[Tool call: lookup]\nArguments: {\"q\":1}\n" }], { finishReason: "STOP" }))],
  ["textual tool call with invalid arguments is text", frame(parts([{ text: "[Tool call: lookup]\nArguments: {oops" }], { finishReason: "STOP" }))],
  ["markdown payloads", `data: ${JSON.stringify({ markdown: "top " })}\n\n` + frame({ markdown: "nested", ...parts([{ text: " text" }], { finishReason: "STOP" }) })],
  ...["STOP", "MAX_TOKENS", "SAFETY", "RECITATION", "MALFORMED_FUNCTION_CALL", "OTHER"].map((reason) => [`finish ${reason}`, frame(parts([{ text: "x" }], { finishReason: reason }))]),
  ["no finish reason", frame(parts([{ text: "cut" }]))],
  ["usage without counts", frame({ ...parts([{ text: "x" }], { finishReason: "STOP" }), usageMetadata: {} })],
  ["junk lines are skipped", `: keep-alive\n\ndata: not json\n\ndata: [DONE]\n\nevent: x\n${frame(parts([{ text: "ok" }], { finishReason: "STOP" }))}`],
  ["carriage returns and a last line without an end", `data: ${JSON.stringify({ response: parts([{ text: "a" }]) })}\r\n\r\ndata: ${JSON.stringify({ response: parts([{ text: "b" }], { finishReason: "STOP" }) })}`],
  ["empty answer", frame({ ...parts([], { finishReason: "STOP" }), usageMetadata: usage })],
];

const answerCases = answers.map(([name, sse]) => {
  const collected = { textContent: "", finishReason: "stop", toolCalls: [], usage: null, remainingCredits: null };
  const partial = { value: "" };
  collector.processAntigravitySSEText(sse, partial, collected);
  collector.flushAntigravitySSEText(partial, collected);
  const hasCalls = collected.toolCalls.length > 0;
  const message = hasCalls
    ? { role: "assistant", content: collected.textContent || null, tool_calls: collected.toolCalls }
    : { role: "assistant", content: collected.textContent };
  return { name, sse, output: plain({ message, finish_reason: hasCalls ? "tool_calls" : collected.finishReason, usage: collected.usage }) };
});

writeFileSync(process.argv[3], `${JSON.stringify({ requests: requestCases, answers: answerCases }, null, 1)}\n`);
console.log(`antigravity-translation: ${requestCases.length} requests, ${answerCases.length} answers`);
