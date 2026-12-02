// Legacy OpenAI chat to Gemini translation (the `gemini` format every
// Gemini-protocol provider is served through): the request body
// (openaiToGeminiRequest), the streamed answer (geminiToOpenAIResponse, one
// call per upstream chunk) and the non-streaming answer
// (translateNonStreamingResponse). The clock is fixed, so generated ids and
// `created` are stable. argv[2] is the legacy checkout URL, argv[3] the
// output file.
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

Date.now = () => 0;
const root = process.argv[2];
const request = await import(`${root}/open-sse/translator/request/openai-to-gemini.ts`);
const stream = await import(`${root}/open-sse/translator/response/gemini-to-openai.ts`);
const whole = await import(`${root}/open-sse/handlers/responseTranslator.ts`);
const { FORMATS } = await import(`${root}/open-sse/translator/formats.ts`);

const plain = (value) => JSON.parse(JSON.stringify(value ?? null));
const png = "data:image/png;base64,AAAA";
const weather = {
  type: "function",
  function: {
    name: "get_weather",
    description: "Look up the weather",
    parameters: { type: "object", properties: { city: { type: "string" } }, required: ["city"] },
  },
};
const user = (content) => ({ role: "user", content });

const requests = [
  ["plain text", "gemini-2.5-flash", { messages: [user("hi")] }],
  ["one system message alone is a user turn", "gemini-2.5-flash", { messages: [{ role: "system", content: "only" }] }],
  ["system instructions", "gemini-2.5-pro", { messages: [{ role: "system", content: "be brief" }, { role: "system", content: [{ type: "text", text: "and " }, { type: "text", text: "kind" }, { type: "image_url", image_url: { url: png } }] }, { role: "developer", content: "dropped" }, user("hi")] }],
  ["generation settings", "gemini-2.5-flash", { messages: [user("hi")], temperature: 0.2, top_p: 0.9, top_k: 40, stop: "END", max_tokens: 50 }],
  ["stop list and completion tokens", "gemini-2.5-pro", { messages: [user("hi")], stop: ["a", "b"], max_completion_tokens: 100, temperature: null }],
  ["output cap of the model", "gemini-2.5-flash", { messages: [user("hi")], max_tokens: 9000000 }],
  ["unknown model", "custom-model", { messages: [user("hi")], max_tokens: 12 }],
  ["older models take no thinking default", "gemini-2.0-flash", { messages: [user("hi")] }],
  ["gemini 1 takes no thinking default", "gemini-1.5-pro", { messages: [user("hi")] }],
  ["gemini 3 flash", "gemini-3-flash", { messages: [user("hi")] }],
  ["gemini 3 pro preview", "gemini-3-pro-preview", { messages: [user("hi")] }],
  ["flash lite keeps its minimum", "gemini-2.5-flash-lite", { messages: [user("hi")], max_tokens: 100 }],
  ["pro keeps its minimum", "gemini-2.5-pro", { messages: [user("hi")], max_tokens: 100 }],
  ["gemma takes no thinking", "gemma-4-27b", { messages: [user("hi")], reasoning_effort: "high" }],
  ...["none", "low", "medium", "high", "auto", "max", "xhigh", "weird"].map((effort) => [`reasoning effort ${effort}`, "gemini-2.5-flash", { messages: [user("hi")], reasoning_effort: effort }]),
  ["reasoning effort on a capped model", "gemini-3-flash", { messages: [user("hi")], reasoning_effort: "high" }],
  ["claude thinking budget", "gemini-2.5-pro", { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 2048 } }],
  ["claude thinking zero", "gemini-2.5-pro", { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 0 } }],
  ["claude thinking on a capped model", "gemini-3-flash", { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: 2048 } }],
  ["claude thinking without a number", "gemini-2.5-pro", { messages: [user("hi")], thinking: { type: "enabled", budget_tokens: "auto" } }],
  ["explicit thinking level", "gemini-3-pro-preview", { messages: [user("hi")], thinking_level: " high " }],
  ["explicit thinking level with effort", "gemini-2.5-flash", { messages: [user("hi")], thinkingLevel: "low", reasoning_effort: "medium" }],
  ["nested thinking level", "gemini-1.5-pro", { messages: [user("hi")], generationConfig: { thinkingConfig: { thinkingLevel: "medium" } } }],
  ["safety settings and cached content", "gemini-2.5-flash", { messages: [user("hi")], safetySettings: [{ category: "HARM_CATEGORY_HARASSMENT", threshold: "BLOCK_NONE" }], cachedContent: "cachedContents/abc" }],
  ["images and files", "gemini-2.5-flash", { messages: [user([
    { type: "text", text: "look" },
    { type: "image_url", image_url: { url: png } },
    { type: "image_url", image_url: { url: "https://example.com/a.png" } },
    { type: "image_url", image_url: { url: "ftp://example.com/a.png" } },
    { type: "image", image: "data:image/jpeg;base64,BBBB" },
    { type: "image", image: { url: "data:image/webp;base64,CCCC" } },
    { type: "file", file: { filename: "a.pdf", file_data: "data:application/pdf;base64,JVBE" } },
    { type: "file", file: { file_data: "JVBERi0=" } },
    { type: "file", data: "QUJD", mime_type: "text/plain" },
    { type: "input_file", file_url: "https://example.com/doc.pdf" },
    { type: "document", document: { url: "data:text/csv;base64,YSxi" } },
    { type: "input_audio", input_audio: { data: "data:audio/wav;base64,UklG", format: "MP3" } },
    { type: "audio", audio: { data: "T2dn" } },
    { type: "input_audio", input_audio: { data: "" } },
    { type: "audio_url", audio_url: { url: "data:audio/ogg;codecs=opus;base64,T2dn" } },
    { type: "audio_url", audio_url: { url: "https://example.com/a.ogg" } },
    { inline_data: { mime_type: "image/gif", data: "R0lG" } },
    { inlineData: { data: "data:image/png;base64,iVBO" } },
    { type: "image", source: { type: "base64", media_type: "image/png", data: "iVBO" } },
    { type: "document", source: { type: "base64", data: "JVBE" } },
    { type: "text" },
    { type: "unknown", value: 1 },
    "bare",
  ])] }],
  ["empty user content is dropped", "gemini-2.5-flash", { messages: [user([]), user("hi")] }],
  ["consecutive turns merge", "gemini-2.5-flash", { messages: [user("a"), user("b"), { role: "assistant", content: "c" }, { role: "assistant", content: [{ type: "text", text: "d" }, { type: "text", text: "e" }] }, user("f")] }],
  ["assistant reasoning", "gemini-2.5-flash", { messages: [user("q"), { role: "assistant", reasoning_content: "thinking", content: "answer" }, user("next")] }],
  ["tool call round trip", "gemini-2.5-flash", { tools: [weather], messages: [
    user("weather?"),
    { role: "assistant", content: null, tool_calls: [{ id: "call_1", type: "function", function: { name: "get_weather", arguments: "{\"city\":\"Paris\"}" } }] },
    { role: "tool", tool_call_id: "call_1", content: "sunny" },
    user("thanks"),
  ] }],
  ["parallel tool calls", "gemini-2.5-pro", { tools: [weather], tool_choice: "required", messages: [
    user("weather?"),
    { role: "assistant", content: "checking", tool_calls: [
      { id: "call_1", type: "function", function: { name: "get_weather", arguments: "{\"city\":\"Paris\"}" } },
      { id: "call_2", type: "function", function: { name: "get_weather", arguments: "" } },
      { id: "call_3", type: "function", function: { name: "get_weather", arguments: "not json" } },
      { id: "call_4", type: "custom", function: { name: "ignored", arguments: "{}" } },
    ] },
    { role: "tool", tool_call_id: "call_2", content: [{ type: "text", text: "rain" }] },
    { role: "tool", tool_call_id: "call_1", content: "sunny" },
    { role: "tool", tool_call_id: "call_3", content: null },
    user("thanks"),
  ] }],
  ["orphaned tool call is dropped", "gemini-2.5-flash", { tools: [weather], messages: [
    user("weather?"),
    { role: "assistant", content: "one", tool_calls: [{ id: "gone", type: "function", function: { name: "get_weather", arguments: "{}" } }] },
    user("again"),
    { role: "assistant", content: "", tool_calls: [{ id: "gone2", type: "function", function: { name: "get_weather", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "nobody", content: "stray" },
    user("more"),
  ] }],
  ["trailing tool call keeps its turn", "gemini-2.5-flash", { tools: [weather], messages: [
    user("weather?"),
    { role: "assistant", tool_calls: [{ id: "last", type: "function", function: { name: "get_weather", arguments: "{\"city\":\"Rome\"}" } }] },
  ] }],
  ["history opening with a tool call", "gemini-2.5-flash", { tools: [weather], messages: [
    { role: "assistant", tool_calls: [{ id: "first", type: "function", function: { name: "get_weather", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "first", content: "sunny" },
    user("and now?"),
  ] }],
  ["vertex drops function call ids", "gemini-2.5-flash", { tools: [weather], messages: [
    user("weather?"),
    { role: "assistant", content: null, tool_calls: [{ id: "call_1", type: "function", function: { name: "get_weather", arguments: "{\"city\":\"Paris\"}" } }] },
    { role: "tool", tool_call_id: "call_1", content: "sunny" },
  ] }, true],
  ["tool names are sanitized", "gemini-2.5-flash", { tools: [
    { type: "function", function: { name: "mcp__server__read-file", description: 5, parameters: { type: "object", properties: {} } } },
    { type: "function", function: { name: "1st.tool", parameters: { type: "object", properties: { a: { type: "integer" } } } } },
    { type: "function", function: { name: "Bash" } },
    { type: "function", function: { name: "x".repeat(70) } },
    { type: "function", function: { name: "read file" } },
    { type: "function", function: { name: "read_file" } },
    { type: "function", function: { name: "  " } },
    { type: "function", function: { name: "---" } },
    { type: "function", function: { name: "Bash" } },
    "junk",
  ], messages: [
    user("go"),
    { role: "assistant", tool_calls: [{ id: "c1", type: "function", function: { name: "mcp__server__read-file", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "c1", content: "done" },
  ] }],
  ...[undefined, "auto", "none", "required", "any", "other", { type: "function", function: { name: "get_weather" } }, { type: "none" }, { type: "any" }, { type: "function" }, 5].map((choice, index) => [`tool choice ${index}`, "gemini-2.5-flash", { tools: [weather], tool_choice: choice, messages: [user("hi")] }]),
  ["tool choice without tools", "gemini-2.5-flash", { tool_choice: "required", messages: [user("hi")] }],
  ["schemas are cleaned", "gemini-2.5-flash", { messages: [user("hi")], tools: [
    { type: "function", function: { name: "strict", strict: true, parameters: { $schema: "http://json-schema.org/draft-07/schema#", type: "object", additionalProperties: false, title: "Args", properties: {
      path: { type: "string", minLength: 1, format: "uri", default: "/", description: "where" },
      mode: { enum: ["r", "w"], title: "Mode" },
      level: { type: "integer", enum: [1, 2, 3] },
      flag: { const: true },
      tags: { type: "array", minItems: 1, uniqueItems: true },
      list: { type: "array", items: { type: "object", additionalProperties: true } },
      either: { type: ["string", "null"] },
      nothing: { type: ["null"] },
      count: { type: "INT64" },
      ratio: { type: "float" },
      mapping: { type: "dict" },
      odd: { type: "weird", items: { type: "string" } },
      nested: { properties: { inner: { type: "string", "x-hint": 1, "~optional": true } }, required: ["inner", "missing", "inner"] },
      wanted: { type: "string", required: true },
      unwanted: { type: "string", required: false },
      bare: { first: { type: "string" }, second: { type: "number" } },
    }, required: ["path", "ghost"] } } },
    { type: "function", function: { name: "no_type", parameters: { properties: { a: { type: "string" } } } } },
    { type: "function", function: { name: "scalar", parameters: { type: "string" } } },
    { type: "function", function: { name: "empty", parameters: {} } },
    { type: "function", function: { name: "absent" } },
    { type: "function", function: { name: "array_parameters", parameters: [1] } },
  ] }],
  ["references and unions are flattened", "gemini-2.5-flash", { messages: [user("hi")], tools: [
    { type: "function", function: { name: "refs", parameters: { type: "object", $defs: { Point: { type: "object", properties: { x: { type: "number" }, y: { type: "number" } }, required: ["x"] }, Loop: { type: "object", properties: { next: { $ref: "#/$defs/Loop" } } }, Name: { type: "string", description: "a name" } }, definitions: { Old: { type: "integer" } }, properties: {
      point: { $ref: "#/$defs/Point", description: "override" },
      loop: { $ref: "#/$defs/Loop" },
      old: { $ref: "#/definitions/Old" },
      missing: { $ref: "#/$defs/Nope", type: "string" },
      external: { $ref: "https://example.com/schema.json" },
      named: { $ref: "#/$defs/Name" },
      optional: { anyOf: [{ type: "string" }, { type: "null" }] },
      choice: { oneOf: [{ type: "null" }, { type: "integer" }, { type: "array", items: { type: "string" } }, { type: "object", properties: { a: { type: "string" } } }] },
      nothing: { anyOf: [{ type: "null" }] },
      empty: { anyOf: [] },
      mixed: { anyOf: [true, { type: "boolean" }], description: "kept" },
      both: { allOf: [{ properties: { a: { type: "string" } }, required: ["a"] }, { properties: { b: { type: "number" } }, required: ["b", "a", 5] }, "junk"], properties: { c: { type: "boolean" } }, required: ["c", 1] },
      single: { allOf: [{ type: "string" }] },
      nested: { type: "array", items: { anyOf: [{ $ref: "#/$defs/Point" }, { type: "null" }] } },
    } } } },
  ] }],
  ["response schema keeps nullability", "gemini-2.5-flash", { messages: [user("hi")], response_format: { type: "json_schema", json_schema: { name: "out", schema: { type: "object", properties: { a: { type: ["string", "null"] }, b: { anyOf: [{ type: "integer" }, { type: "null" }] }, c: { oneOf: [{ type: "null" }, { $ref: "#/$defs/T" }] }, d: { type: ["number"] } }, $defs: { T: { type: "boolean" } } } } } }],
  ["google search tool", "gemini-2.5-flash", { messages: [user("hi")], tools: [weather, { type: "web_search" }] }],
  ["google search function", "gemini-2.5-flash", { messages: [user("hi")], tools: [weather, { type: "function", function: { name: "google_search", parameters: { type: "object", properties: {} } } }] }],
  ["google search object", "gemini-2.5-flash", { messages: [user("hi")], tools: [{ google_search: { a: 1 } }] }],
  ["gemini and claude style tools", "gemini-2.5-flash", { messages: [user("hi")], tools: [
    { functionDeclarations: [{ name: "native", description: "n", parameters: { type: "object", properties: { a: { type: "string" } } } }, { name: " " }, 5] },
    { name: "claude_tool", description: "c", input_schema: { type: "object", properties: { b: { type: "boolean" } } } },
  ] }],
  ["response format json object", "gemini-2.5-flash", { messages: [user("hi")], response_format: { type: "json_object" } }],
  ["response format text", "gemini-2.5-flash", { messages: [user("hi")], response_format: { type: "text" } }],
  ["response format schema", "gemini-2.5-flash", { messages: [user("hi")], response_format: { type: "json_schema", json_schema: { name: "out", strict: true, schema: { type: "object", additionalProperties: false, properties: { answer: { type: "string" } }, required: ["answer"] } } } }],
  ["response format bare schema", "gemini-2.5-flash", { messages: [user("hi")], response_format: { type: "json_schema", json_schema: { type: "object", properties: { n: { type: "number" } } } } }],
  ["ignored fields", "gemini-2.5-flash", { messages: [user("hi")], user: "u", seed: 1, n: 1, frequency_penalty: 0.5, stream: true, stream_options: { include_usage: true }, metadata: { a: "b" } }],
  ["no messages", "gemini-2.5-flash", {}],
];

const requestCases = requests.map(([name, model, body, vertex]) => {
  const output = request.openaiToGeminiRequest(model, structuredClone(body), false, vertex ? { _provider: "vertex" } : null);
  const names = output._toolNameMap instanceof Map ? [...output._toolNameMap.entries()] : [];
  const sent = plain(output);
  delete sent._toolNameMap;
  return { name, model, body: plain(body), vertex: vertex === true, output: sent, names };
});

const text = (value, extra = {}) => ({ candidates: [{ content: { role: "model", parts: [{ text: value }] }, ...extra }] });
const usage = { promptTokenCount: 10, candidatesTokenCount: 5, totalTokenCount: 22, thoughtsTokenCount: 7, cachedContentTokenCount: 4 };
const streams = [
  ["text and stop", [], [
    { responseId: "resp_1", modelVersion: "gemini-2.5-flash", ...text("Hel") },
    text("lo"),
    { ...text("", { finishReason: "STOP" }), usageMetadata: usage },
  ]],
  ["no response id", [], [text("Hi", { finishReason: "MAX_TOKENS" })]],
  ["thoughts and signatures", [], [
    { responseId: "r", candidates: [{ content: { parts: [{ thought: true, text: "pondering" }, { thought: true, text: "" }, { thoughtSignature: "sig" }, { thoughtSignature: "sig2", text: "signed text" }, { text: "plain" }] } }] },
    { candidates: [{ content: { parts: [] }, finishReason: "STOP" }], usageMetadata: { promptTokenCount: 3, candidatesTokenCount: 0, totalTokenCount: 9, thoughtsTokenCount: 2 } },
  ]],
  ["tool calls", [["get_weather", "get_weather"], ["mcp_server_read_file", "mcp__server__read-file"], ["bash", "Bash"]], [
    { responseId: "r", candidates: [{ content: { parts: [
      { functionCall: { name: "get_weather", args: { city: "Paris" } } },
      { functionCall: { id: "native-id", name: "mcp_server_read_file", args: "{\"path\":\"/a\"}" } },
      { thoughtSignature: "sig", functionCall: { name: "BASH" } },
      { functionCall: { name: "unknown_tool", args: "not json" } },
    ] } }] },
    { candidates: [{ content: { parts: [] }, finishReason: "STOP" }], usageMetadata: { promptTokenCount: 1, candidatesTokenCount: 2, totalTokenCount: 3 } },
  ]],
  ["malformed function call", [], [
    { responseId: "r", ...text("trying") },
    { candidates: [{ finishReason: "MALFORMED_FUNCTION_CALL", finishMessage: "bad call" }] },
  ]],
  ["unexpected tool call without a message", [], [{ candidates: [{ finishReason: "UNEXPECTED_TOOL_CALL" }] }]],
  ...["STOP", "MAX_TOKENS", "SAFETY", "RECITATION", "BLOCKLIST", "PROHIBITED_CONTENT", "OTHER", "FINISH_REASON_UNSPECIFIED", "LANGUAGE", "SPII", "IMAGE_SAFETY"].map((reason) => [`finish ${reason}`, [], [{ responseId: "r", ...text("x", { finishReason: reason }) }]]),
  ["prompt feedback block", [], [{ promptFeedback: { blockReason: "SAFETY" } }]],
  ["empty chunk", [], [{}, { usageMetadata: usage }, { responseId: "r", ...text("late", { finishReason: "STOP" }) }]],
  ["inline image and grounding", [], [
    { responseId: "r", candidates: [{ content: { parts: [{ inlineData: { mimeType: "image/jpeg", data: "AAAA" } }, { inline_data: { data: "BBBB" } }] }, groundingMetadata: { groundingChunks: [{ web: { title: "Site", uri: "https://example.com" } }, { retrievedContext: {} }] } }] },
    { candidates: [{ content: { parts: [{ text: "done" }] }, groundingMetadata: { groundingChunks: [{ web: { title: "Again", uri: "https://example.org" } }] }, finishReason: "STOP" }] },
  ]],
  ["usage without candidates count", [], [{ responseId: "r", ...text("x", { finishReason: "STOP" }), usageMetadata: { promptTokenCount: 4, totalTokenCount: 10, thoughtsTokenCount: 1 } }]],
  ["usage with nothing", [], [{ responseId: "r", ...text("x", { finishReason: "STOP" }), usageMetadata: {} }]],
  ["wrapped response", [], [{ response: { responseId: "wrapped", modelVersion: "gemini-2.5-pro", ...text("in an envelope", { finishReason: "STOP" }) } }]],
];

const streamCases = streams.map(([name, names, chunks]) => {
  const state = { toolCalls: new Map(), toolNameMap: names.length > 0 ? new Map(names) : null };
  const output = chunks.map((chunk) => plain(stream.geminiToOpenAIResponse(structuredClone(chunk), state)));
  return { name, names, chunks: plain(chunks), output, finish: state.finishReason ?? null };
});

const errorState = { toolCalls: new Map() };
stream.geminiToOpenAIResponse({ error: { code: 503, message: "overloaded", status: "UNAVAILABLE" } }, errorState);
const errorCase = { chunk: { error: { code: 503, message: "overloaded", status: "UNAVAILABLE" } }, upstreamError: plain(errorState.upstreamError) };

const answers = [
  ["text", [], { responseId: "resp_1", modelVersion: "gemini-2.5-flash", ...text("Hello", { finishReason: "STOP" }), usageMetadata: usage }],
  ["no ids", [], text("Hello")],
  ["created from the answer", [], { createTime: "2026-01-02T03:04:05.678Z", ...text("Hello", { finishReason: "STOP" }) }],
  ["thoughts", [], { responseId: "r", candidates: [{ content: { parts: [{ thought: true, text: "one" }, { thought: true, text: "two" }, { thoughtSignature: "sig" }, { text: "an" }, { text: "swer" }] }, finishReason: "STOP" }], usageMetadata: { promptTokenCount: 3, candidatesTokenCount: 2, totalTokenCount: 9, thoughtsTokenCount: 4 } }],
  ["tool calls", [["get_weather", "get_weather"], ["bash", "Bash"]], { responseId: "r", candidates: [{ content: { parts: [
    { functionCall: { name: "get_weather", args: { city: "Paris" } } },
    { functionCall: { id: "native-id", name: "BASH", args: "{\"command\":\"ls\"}" } },
    { functionCall: { name: "other" } },
  ] }, finishReason: "STOP" }] }],
  ["text and image", [], { responseId: "r", candidates: [{ content: { parts: [{ text: "see" }, { inlineData: { mimeType: "image/png", data: "AAAA" } }] }, finishReason: "STOP" }] }],
  ["image only", [], { responseId: "r", candidates: [{ content: { parts: [{ inline_data: { data: "AAAA" } }] }, finishReason: "STOP" }] }],
  ["empty candidate", [], { responseId: "r", candidates: [{ finishReason: "MAX_TOKENS" }] }],
  ["two candidates", [], { responseId: "r", candidates: [{ content: { parts: [{ text: "a" }] }, finishReason: "STOP" }, { content: { parts: [{ text: "b" }] }, finishReason: "SAFETY" }] }],
  ["prompt feedback block", [], { promptFeedback: { blockReason: "SAFETY" }, usageMetadata: { promptTokenCount: 2, totalTokenCount: 2 } }],
  ["malformed function call", [], { responseId: "r", candidates: [{ finishReason: "MALFORMED_FUNCTION_CALL", finishMessage: "bad" }] }],
  ["cached usage", [], { responseId: "r", ...text("x", { finishReason: "STOP" }), usageMetadata: { promptTokenCount: 10, candidatesTokenCount: 1, totalTokenCount: 11, cachedContentTokenCount: 6 } }],
];

const answerCases = answers.map(([name, names, body]) => ({
  name,
  names,
  body: plain(body),
  output: plain(whole.translateNonStreamingResponse(structuredClone(body), FORMATS.GEMINI, FORMATS.OPENAI, names.length > 0 ? new Map(names) : null)),
}));

writeFileSync(process.argv[3], `${JSON.stringify({ requests: requestCases, streams: streamCases, error: errorCase, answers: answerCases }, null, 1)}\n`);
console.log(`gemini-translation: ${requestCases.length} requests, ${streamCases.length} streams, ${answerCases.length} answers`);
