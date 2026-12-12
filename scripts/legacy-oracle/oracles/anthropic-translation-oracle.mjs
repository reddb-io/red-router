// Oracle of the OpenAI Chat Completions <-> Anthropic Messages translation:
// the legacy `openaiToClaudeRequest`, the Claude branch of
// `translateNonStreamingResponse` followed by `sanitizeOpenAIResponse`, and
// the stream translator `claudeToOpenAIResponse`.
//
// The request translator reads the model output cap through
// `src/lib/modelCapabilities.ts`, which reaches the db layer. The native
// translator takes that cap as an argument, so the module is replaced by a
// stub that returns the cap of the case being run.
//
// Objects whose serialized key order reaches a string (a JSON schema in a
// system instruction, an unpaired tool result) are written with sorted keys:
// `serde_json::Value` sorts keys and the legacy keeps insertion order.
import { registerHooks } from "node:module";
import { writeFileSync } from "node:fs";

const base = process.argv[2];
const out = process.argv[3];

globalThis.__anthropicTranslationCap = null;
const capStub = `export function capMaxOutputTokens() { return globalThis.__anthropicTranslationCap; }
export function capThinkingBudget(_input, budget) { return budget; }
export function getResolvedModelCapabilities() { return null; }
export function supportsReasoning() { return false; }
export function supportsVision() { return false; }
export function supportsToolCalling() { return true; }
export function getModelContextLimit() { return null; }
export function getMaxOutputTokens() { return null; }
`;
const capStubUrl = `data:text/javascript,${encodeURIComponent(capStub)}`;
registerHooks({
  resolve(specifier, context, next) {
    if (/(^|\/)lib\/modelCapabilities(\.ts)?$/.test(specifier)) {
      return { url: capStubUrl, shortCircuit: true, format: "module" };
    }
    return next(specifier, context);
  },
});

const { openaiToClaudeRequest } = await import(`${base}/open-sse/translator/request/openai-to-claude.ts`);
const { prepareClaudeRequest } = await import(`${base}/open-sse/translator/helpers/claudeHelper.ts`);
const { shouldPreserveCacheControl } = await import(`${base}/open-sse/utils/cacheControlPolicy.ts`);
const { claudeToOpenAIResponse } = await import(`${base}/open-sse/translator/response/claude-to-openai.ts`);
const { translateNonStreamingResponse } = await import(`${base}/open-sse/handlers/responseTranslator.ts`);
const { sanitizeOpenAIResponse, sanitizeStreamingChunk, shouldParseTextualReasoningTags } = await import(`${base}/open-sse/handlers/responseSanitizer.ts`);
const { resolveSuppressThinkClose } = await import(`${base}/open-sse/utils/thinkCloseMarker.ts`);
const { hasValuableContent } = await import(`${base}/open-sse/utils/streamHelpers.ts`);
const { isStripReasoningRequested } = await import(`${base}/open-sse/handlers/chatCore/headers.ts`);
const { normalizeOpenAICompatibleFinishReason } = await import(`${base}/open-sse/utils/finishReason.ts`);

const clone = (value) => JSON.parse(JSON.stringify(value));

// ---------------------------------------------------------------- request

const SONNET = "claude-sonnet-4-5-20250929";
const HAIKU = "claude-haiku-4-5-20251001";
const OPUS47 = "claude-opus-4-7";
const OPUS46 = "claude-opus-4-6";
const OLD = "claude-3-5-sonnet-20241022";
const FABLE = "claude-fable-5";
const OTHER = "glm-5";

const requests = [];
function translate(model, body, cap, prefixed) {
  globalThis.__anthropicTranslationCap = cap;
  const input = clone(body);
  if (!prefixed) input._disableToolPrefix = true;
  const result = openaiToClaudeRequest(model, input, body.stream === true, null);
  const toolNameMap = result._toolNameMap instanceof Map ? Object.fromEntries(result._toolNameMap) : null;
  delete result._toolNameMap;
  return { out: clone(result), toolNameMap };
}
function req(name, model, body, cap = null) {
  const row = { name, model, cap, body, out: translate(model, body, cap, false).out };
  // Pin the default proxy_ translation and its per-attempt map alongside the opt-out form.
  const hasTools =
    (Array.isArray(body.tools) && body.tools.length > 0) ||
    (Array.isArray(body.messages) && body.messages.some((message) => Array.isArray(message?.tool_calls)));
  if (hasTools) {
    const prefixed = translate(model, body, cap, true);
    row.prefixed = { out: prefixed.out, tool_name_map: prefixed.toolNameMap };
  }
  requests.push(row);
}

const hello = [{ role: "user", content: "hello" }];
const weatherTool = {
  type: "function",
  function: { name: "weather", description: "Weather by city", parameters: { type: "object", properties: { city: { type: "string" } }, required: ["city"] } },
};
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
const PDF = "JVBERi0xLjQKJcfsj6IKMSAwIG9iago8PC9UeXBlL0NhdGFsb2c+PgplbmRvYmoK";
const SIGNATURE = "c2lnbmF0dXJlLWZyb20tYW50aHJvcGlj";

req("plain", OLD, { model: "alias", messages: hello });
req("stream", OLD, { model: "alias", messages: hello, stream: true, stream_options: { include_usage: true } });
req("stream-not-boolean", OLD, { model: "alias", messages: hello, stream: "invalid" });
req("dropped-fields", OLD, {
  model: "alias",
  messages: hello,
  user: "user-1234",
  metadata: { trace: "abc" },
  seed: 7,
  n: 2,
  presence_penalty: 0.5,
  frequency_penalty: 0.25,
  logit_bias: { 50256: -100 },
  logprobs: true,
  top_logprobs: 3,
  modalities: ["text", "audio"],
  audio: { voice: "alloy", format: "wav" },
  service_tier: "auto",
  store: true,
  prediction: { type: "content", content: "x" },
  parallel_tool_calls: true,
  web_search_options: { search_context_size: "low" },
  reasoning: { effort: "high" },
  verbosity: "low",
  prompt_cache_key: "k",
  safety_identifier: "s",
});

// Sampling and stop sequences.
req("temperature-and-top-p", OLD, { messages: hello, temperature: 0.4, top_p: 0.9 });
req("top-p-alone", OLD, { messages: hello, top_p: 0.9 });
req("temperature-forced-thinking-model", SONNET, { messages: hello, temperature: 0.4, top_p: 0.9 });
req("temperature-null", OLD, { messages: hello, temperature: null });
req("temperature-other-model", OTHER, { messages: hello, temperature: 1 });
req("stop-string", OLD, { messages: hello, stop: "END" });
req("stop-array", OLD, { messages: hello, stop: ["END", "STOP"] });
req("stop-null", OLD, { messages: hello, stop: null });
req("stop-empty-array", OLD, { messages: hello, stop: [] });

// max_tokens.
req("max-tokens", OLD, { messages: hello, max_tokens: 100 });
req("max-completion-tokens", OLD, { messages: hello, max_completion_tokens: 200 });
req("max-tokens-both", OLD, { messages: hello, max_tokens: 100, max_completion_tokens: 200 });
req("max-tokens-null-then-completion", OLD, { messages: hello, max_tokens: null, max_completion_tokens: 300 });
req("max-tokens-zero", OLD, { messages: hello, max_tokens: 0 });
req("max-tokens-negative", OLD, { messages: hello, max_tokens: -5 });
req("max-tokens-tool-floor", OLD, { messages: hello, max_tokens: 100, tools: [weatherTool] });
req("max-tokens-tool-above-floor", OLD, { messages: hello, max_tokens: 40000, tools: [weatherTool] });
req("max-tokens-empty-tools", OLD, { messages: hello, max_tokens: 100, tools: [] });
req("max-tokens-cap", OLD, { messages: hello }, 8192);
req("max-tokens-cap-tools", OLD, { messages: hello, max_tokens: 100, tools: [weatherTool] }, 8192);
req("max-tokens-under-cap", OLD, { messages: hello, max_tokens: 100 }, 8192);

// reasoning_effort across models.
for (const model of [SONNET, HAIKU, OPUS47, OPUS46, OLD, FABLE, OTHER]) {
  for (const effort of ["low", "medium", "high", "xhigh", "max", "none", "minimal", "HIGH"]) {
    req(`effort-${effort}-${model}`, model, { messages: hello, reasoning_effort: effort });
  }
}
// The thinking budget against the caller limit and the output cap.
for (const model of [SONNET, HAIKU, OTHER]) {
  for (const cap of [null, 64000, 128000, 8192, 1500]) {
    for (const maxTokens of [undefined, 32000, 500]) {
      for (const effort of ["high", "low"]) {
        const body = { messages: hello, reasoning_effort: effort };
        if (maxTokens !== undefined) body.max_tokens = maxTokens;
        req(`fit-${effort}-${model}-cap${cap}-max${maxTokens}`, model, body, cap);
      }
    }
  }
}
req("effort-with-temperature", OLD, { messages: hello, reasoning_effort: "low", temperature: 0.3 });
req("effort-none-with-temperature", OLD, { messages: hello, reasoning_effort: "none", temperature: 0.3 });
req("effort-empty", OLD, { messages: hello, reasoning_effort: "" });
req("effort-adaptive-cap", OPUS47, { messages: hello, reasoning_effort: "high", max_tokens: 4000 }, 128000);

// The Anthropic `thinking` object sent through Chat Completions.
req("thinking-enabled", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 2000 } });
req("thinking-no-type", OLD, { messages: hello, thinking: { budget_tokens: 4096 } });
req("thinking-disabled", OLD, { messages: hello, thinking: { type: "disabled" }, temperature: 0.2 });
req("thinking-adaptive-downgrade", HAIKU, { messages: hello, thinking: { type: "adaptive" } });
req("thinking-adaptive-downgrade-budget", SONNET, { messages: hello, thinking: { type: "adaptive", budget_tokens: 5000 } });
req("thinking-adaptive-downgrade-unknown-model", OTHER, { messages: hello, thinking: { type: "adaptive" } });
req("thinking-adaptive-kept", OPUS47, { messages: hello, thinking: { type: "adaptive" } });
req("thinking-adaptive-kept-fable", FABLE, { messages: hello, thinking: { type: "adaptive" }, temperature: 0.5 });
req("thinking-and-effort", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 3000 }, reasoning_effort: "high" });
req("thinking-disabled-and-effort", OLD, { messages: hello, thinking: { type: "disabled" }, reasoning_effort: "high" });
req("thinking-and-effort-none", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 3000 }, reasoning_effort: "none" });
req("thinking-with-temperature", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 2000 }, temperature: 0.3, top_p: 0.5 });
req("thinking-max-tokens-field", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 2000, max_tokens: 9000 } });
req("thinking-squeezed", OLD, { messages: hello, max_tokens: 32000, thinking: { type: "enabled", budget_tokens: 100000 } }, 64000);
req("thinking-too-tight", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 5000 } }, 1200);
req("thinking-zero-budget", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 0 } });
req("thinking-summary-marker", OLD, { messages: hello, thinking: { type: "enabled", budget_tokens: 2000 }, _omnirouteCopilotReasoningSummary: "summarized" });

// Content parts.
req("text-parts", OLD, { messages: [{ role: "user", content: [{ type: "text", text: "one" }, { type: "text", text: "" }, { type: "text", text: "two" }] }] });
req("image-data-url", OLD, { messages: [{ role: "user", content: [{ type: "text", text: "what is this" }, { type: "image_url", image_url: { url: `data:image/png;base64,${PNG}`, detail: "high" } }] }] });
req("image-http-url", OLD, { messages: [{ role: "user", content: [{ type: "image_url", image_url: { url: "https://example.com/cat.png" } }] }] });
req("image-url-string", OLD, { messages: [{ role: "user", content: [{ type: "image_url", image_url: "  https://example.com/cat.png  " }] }] });
req("image-url-empty", OLD, { messages: [{ role: "user", content: [{ type: "text", text: "x" }, { type: "image_url", image_url: { url: "" } }, { type: "image_url" }] }] });
req("image-data-url-not-base64", OLD, { messages: [{ role: "user", content: [{ type: "image_url", image_url: { url: "data:image/png,raw" } }] }] });
req("image-part-source", OLD, { messages: [{ role: "user", content: [{ type: "image", source: { type: "base64", media_type: "image/png", data: PNG } }] }] });
req("image-part-string", OLD, { messages: [{ role: "user", content: [{ type: "image", image: `data:image/jpeg;base64,${PNG}` }, { type: "image", image: "https://example.com/dog.jpg" }, { type: "image" }] }] });
req("file-pdf", OLD, { messages: [{ role: "user", content: [{ type: "file", file: { filename: "report.pdf", file_data: `data:application/pdf;base64,${PDF}` } }, { type: "text", text: "summarise" }] }] });
req("file-pdf-no-name", OLD, { messages: [{ role: "user", content: [{ type: "file", file: { file_data: `data:application/pdf;base64,${PDF}` } }] }] });
req("file-image", OLD, { messages: [{ role: "user", content: [{ type: "file", file: { filename: "a.png", data: `data:image/png;base64,${PNG}` } }] }] });
req("file-video-dropped", OLD, { messages: [{ role: "user", content: [{ type: "text", text: "x" }, { type: "file", file: { filename: "a.mp4", file_data: "data:video/mp4;base64,AAAA" } }] }] });
req("file-url", OLD, { messages: [{ role: "user", content: [{ type: "file", file: { filename: "doc.pdf", file_data: "https://example.com/doc.pdf" } }, { type: "file", file: { file_data: "HTTP://example.com/b.pdf" } }] }] });
req("file-id-dropped", OLD, { messages: [{ role: "user", content: [{ type: "text", text: "x" }, { type: "file", file: { file_id: "file-123" } }] }] });
req("audio-dropped", OLD, { messages: [{ role: "user", content: [{ type: "text", text: "listen" }, { type: "input_audio", input_audio: { data: "AAAA", format: "wav" } }] }] });
req("only-dropped-parts", OLD, { messages: [{ role: "user", content: [{ type: "input_audio", input_audio: { data: "AAAA", format: "wav" } }] }] });
req("empty-user-string", OLD, { messages: [{ role: "user", content: "" }, { role: "user", content: "second" }] });

// System and developer messages.
req("system-first", OLD, { messages: [{ role: "system", content: "Be concise" }, ...hello] });
req("developer", OLD, { messages: [{ role: "developer", content: "Be formal" }, ...hello] });
req("system-mid-conversation", OLD, { messages: [{ role: "system", content: "First" }, ...hello, { role: "assistant", content: "hi" }, { role: "system", content: "Second" }, { role: "user", content: "again" }] });
req("system-array-content", OLD, { messages: [{ role: "system", content: [{ type: "text", text: "A" }, { type: "image_url", image_url: { url: "https://example.com/x.png" } }, { type: "text", text: "B" }] }, ...hello] });
req("system-empty", OLD, { messages: [{ role: "system", content: "" }, ...hello] });
req("system-null-content", OLD, { messages: [{ role: "system", content: null }, ...hello] });
req("system-only", OLD, { messages: [{ role: "system", content: "Write a title" }] });
req("system-and-developer-only", OLD, { messages: [{ role: "system", content: "A" }, { role: "developer", content: "B" }] });
req("body-system-string", OLD, { system: "Top level", messages: hello });
req("body-system-array", OLD, { system: [{ type: "text", text: "Top level", cache_control: { type: "ephemeral" } }], messages: hello });
req("body-system-string-and-message", OLD, { system: "Top level", messages: [{ role: "system", content: "From message" }, ...hello] });
req("body-system-array-and-message", OLD, { system: [{ type: "text", text: "Top level" }], messages: [{ role: "system", content: "From message" }, ...hello] });
req("body-system-empty-string", OLD, { system: "", messages: hello });

// response_format.
req("json-object", OLD, { messages: hello, response_format: { type: "json_object" } });
req("json-object-with-system", OLD, { messages: [{ role: "system", content: "Be concise" }, ...hello], response_format: { type: "json_object" } });
req("json-schema", OLD, {
  messages: hello,
  response_format: {
    type: "json_schema",
    json_schema: {
      name: "answer",
      strict: true,
      schema: { additionalProperties: false, properties: { answer: { type: "string" }, tags: { items: { type: "string" }, type: "array" } }, required: ["answer"], type: "object" },
    },
  },
});
req("json-schema-empty-containers", OLD, { messages: hello, response_format: { type: "json_schema", json_schema: { schema: { properties: {}, required: [], type: "object" } } } });
req("json-schema-without-schema", OLD, { messages: hello, response_format: { type: "json_schema", json_schema: { name: "answer" } } });
req("response-format-text", OLD, { messages: hello, response_format: { type: "text" } });

// Tool history.
const call = (id, name, args) => ({ id, type: "function", function: { name, arguments: args } });
req("tool-round-trip", OLD, {
  max_tokens: 64,
  messages: [
    { role: "system", content: "Be concise" },
    { role: "user", content: "Weather?" },
    { role: "assistant", content: null, tool_calls: [call("call_1", "weather", '{"city":"Paris"}')] },
    { role: "tool", tool_call_id: "call_1", content: "sunny" },
  ],
  tools: [weatherTool],
  tool_choice: "auto",
});
req("tool-two-calls", OLD, {
  messages: [
    { role: "user", content: "Weather in two cities?" },
    { role: "assistant", content: "Checking", tool_calls: [call("call_1", "weather", '{"city":"Paris"}'), call("call_2", "weather", '{"city":"Rome"}')] },
    { role: "tool", tool_call_id: "call_2", content: "rain" },
    { role: "tool", tool_call_id: "call_1", content: "sunny" },
    { role: "assistant", content: "Paris is sunny, Rome is rainy." },
    { role: "user", content: "thanks" },
  ],
  tools: [weatherTool],
});
req("tool-result-rich-content", OLD, {
  messages: [
    { role: "user", content: "Screenshot?" },
    { role: "assistant", tool_calls: [call("call_1", "screenshot", "{}")] },
    { role: "tool", tool_call_id: "call_1", content: [{ type: "text", text: "" }, { type: "text", text: "captured" }, { type: "image_url", image_url: { url: `data:image/png;base64,${PNG}` } }, { type: "image_url", image_url: "https://example.com/shot.png" }] },
  ],
});
req("tool-result-without-id", OLD, {
  messages: [{ role: "user", content: "x" }, { role: "assistant", tool_calls: [call("call_1", "f", "{}")] }, { role: "tool", content: "orphan" }, { role: "tool", tool_call_id: "call_1", content: "ok" }],
});
req("tool-id-sanitised", OLD, {
  messages: [{ role: "user", content: "x" }, { role: "assistant", tool_calls: [call("call:1/a.b", "f", "{}")] }, { role: "tool", tool_call_id: "call:1/a.b", content: "ok" }],
});
req("tool-id-numeric", OLD, {
  messages: [{ role: "user", content: "x" }, { role: "assistant", tool_calls: [call("42", "f", "{}")] }, { role: "tool", tool_call_id: 42, content: "ok" }],
});
req("tool-arguments-invalid", OLD, {
  messages: [
    { role: "user", content: "x" },
    { role: "assistant", tool_calls: [call("c1", "f", '{"broken":'), call("c2", "f", "[1,2]"), call("c3", "f", '"text"'), call("c4", "f", ""), call("c5", "f", { already: "object" }), call("c6", "f", null)] },
  ],
});
req("tool-calls-skipped", OLD, {
  messages: [
    { role: "user", content: "x" },
    { role: "assistant", content: "kept", tool_calls: [call("c1", "", "{}"), call("c2", "   ", "{}"), { id: "c3", type: "custom", function: { name: "f", arguments: "{}" } }, { id: "c4", type: "function" }] },
  ],
});
req("assistant-empty-dropped", OLD, { messages: [{ role: "user", content: "x" }, { role: "assistant", content: null }, { role: "assistant", content: "" }, { role: "user", content: "y" }] });
req("assistant-only-skipped-calls", OLD, { messages: [{ role: "user", content: "x" }, { role: "assistant", tool_calls: [call("c1", "", "{}")] }, { role: "user", content: "y" }] });
req("adjacency-repair", OLD, {
  messages: [
    { role: "user", content: "x" },
    { role: "assistant", tool_calls: [call("c1", "f", "{}")] },
    { role: "user", content: "still there?" },
    { role: "tool", tool_call_id: "c1", content: "done" },
  ],
});
req("unpaired-tool-result", OLD, {
  messages: [
    { role: "user", content: "x" },
    { role: "tool", tool_call_id: "ghost", content: "nobody asked" },
    { role: "tool", tool_call_id: "ghost2", content: [{ text: "rich", type: "text" }] },
    { role: "user", content: "y" },
  ],
});
req("duplicate-tool-result", OLD, {
  messages: [
    { role: "user", content: "x" },
    { role: "assistant", tool_calls: [call("c1", "f", "{}")] },
    { role: "tool", tool_call_id: "c1", content: "first" },
    { role: "tool", tool_call_id: "c1", content: "second" },
  ],
});
req("tool-result-before-call", OLD, {
  messages: [{ role: "user", content: "x" }, { role: "tool", tool_call_id: "c1", content: "early" }, { role: "assistant", tool_calls: [call("c1", "f", "{}")] }, { role: "user", content: "y" }],
});
req("assistant-array-content", OLD, {
  messages: [
    { role: "user", content: "x" },
    {
      role: "assistant",
      content: [
        { type: "thinking", thinking: "signed", signature: SIGNATURE },
        { type: "thinking", thinking: "unsigned" },
        { type: "thinking", thinking: "empty signature", signature: "" },
        { type: "redacted_thinking", data: "ZGF0YQ==" },
        { type: "redacted_thinking", data: "" },
        { type: "text", text: "answer" },
        { type: "text", text: "" },
        { type: "tool_use", id: "toolu_1", name: "f", input: { a: 1 } },
        { type: "tool_use", id: "toolu_2", name: " ", input: {} },
        { type: "image_url", image_url: { url: "https://example.com/x.png" } },
      ],
    },
    { role: "user", content: [{ type: "tool_result", tool_use_id: "toolu_1", content: "ok" }] },
  ],
});
req("user-tool-result-parts", OLD, {
  messages: [
    { role: "user", content: "x" },
    { role: "assistant", content: [{ type: "tool_use", id: "t:1", name: "f", input: {} }, { type: "tool_use", id: "t2", name: "g", input: {} }] },
    {
      role: "user",
      content: [
        { type: "tool_result", tool_use_id: "t:1", content: [{ type: "text", text: "" }, { type: "text", text: "body" }, { type: "image_url", image_url: { url: `data:image/png;base64,${PNG}` } }], is_error: true },
        { type: "tool_result", content: "no id" },
        { type: "tool_result", tool_use_id: "t2", content: "plain", is_error: false },
        { type: "text", text: "and a question" },
      ],
    },
  ],
});
req("reasoning-content-replay", OLD, {
  reasoning_effort: "low",
  messages: [
    { role: "user", content: "x" },
    { role: "assistant", reasoning_content: "I should call f", tool_calls: [call("c1", "f", "{}")] },
    { role: "tool", tool_call_id: "c1", content: "ok" },
    { role: "assistant", reasoning_content: "no tool here", content: "done" },
    { role: "user", content: "y" },
  ],
});
req("reasoning-content-without-thinking", OLD, {
  messages: [{ role: "user", content: "x" }, { role: "assistant", reasoning_content: "I should call f", tool_calls: [call("c1", "f", "{}")] }, { role: "tool", tool_call_id: "c1", content: "ok" }],
});
req("reasoning-content-thinking-disabled", OLD, {
  thinking: { type: "disabled" },
  messages: [{ role: "user", content: "x" }, { role: "assistant", reasoning_content: "I should call f", tool_calls: [call("c1", "f", "{}")] }, { role: "tool", tool_call_id: "c1", content: "ok" }],
});
req("consecutive-roles-merge", OLD, {
  messages: [{ role: "user", content: "one" }, { role: "user", content: "two" }, { role: "assistant", content: "three" }, { role: "assistant", content: "four" }, { role: "user", content: "five" }],
});
req("assistant-last-turn", OLD, { messages: [{ role: "user", content: "one" }, { role: "assistant", content: "prefill" }] });
req("unknown-role", OLD, { messages: [{ role: "user", content: "one" }, { role: "function", name: "f", content: "legacy function result" }, { role: "user", content: "two" }] });
req("assistant-content-parts-string-join", OLD, { messages: [{ role: "user", content: "one" }, { role: "assistant", content: [{ type: "text", text: "a" }, { type: "text", text: "b" }] }, { role: "user", content: "two" }] });

// Tool declarations.
const tools = (...list) => ({ messages: hello, tools: list });
req("tools-standard", OLD, tools(weatherTool, { type: "function", function: { name: "clock", parameters: { type: "object", properties: {} } } }));
req("tools-bare", OLD, tools({ function: { name: "bare", description: "No wrapper type", parameters: { type: "object", properties: { a: { type: "number" } } } } }));
req("tools-claude-shape", OLD, tools({ name: "native", description: "Claude shape", input_schema: { type: "object", properties: { a: { type: "number" } } } }));
req("tools-no-parameters", OLD, tools({ type: "function", function: { name: "noargs" } }));
req("tools-object-without-properties", OLD, tools({ type: "function", function: { name: "f", parameters: { type: "object" } } }));
req("tools-strict-dropped", OLD, tools({ type: "function", function: { name: "f", strict: true, description: "", parameters: { type: "object", properties: {} } } }));
req("tools-root-any-of", OLD, tools({ type: "function", function: { name: "f", parameters: { anyOf: [{ type: "object", properties: { a: { type: "string" } }, required: ["a"] }, { type: "object", properties: { b: { type: "number" }, a: { type: "number" } } }, { type: "string" }, "junk"] } } }));
req("tools-root-one-of", OLD, tools({ type: "function", function: { name: "f", parameters: { type: "object", properties: { base: { type: "string" } }, required: ["base"], oneOf: [{ properties: { a: { type: "string" } } }, { type: ["object", "null"], properties: { b: { type: "string" } } }] } } }));
req("tools-root-all-of", OLD, tools({ type: "function", function: { name: "f", parameters: { allOf: [{ type: "object", properties: { a: { type: "string" } }, required: ["a"] }, { properties: { b: { type: "number" } }, required: ["b", "a", 3] }] } } }));
req("tools-root-union-malformed", OLD, tools({ type: "function", function: { name: "f", parameters: { type: "object", anyOf: "nope", properties: { a: { type: "string" } } } } }));
req("tools-nested-union-kept", OLD, tools({ type: "function", function: { name: "f", parameters: { type: "object", properties: { a: { anyOf: [{ type: "string" }, { type: "number" }] } } } } }));
req("tools-unnamed-dropped", OLD, tools({ type: "function", function: { description: "nameless" } }, { type: "function", function: { name: "  ", parameters: { type: "object" } } }, weatherTool));
req("tools-all-dropped", OLD, tools({ type: "function", function: { description: "nameless" } }));
req("tools-name-trimmed", OLD, tools({ type: "function", function: { name: "  padded  ", parameters: { type: "object", properties: {} } } }));
req("tools-custom-type", OLD, tools({ type: "custom", name: "freeform", description: "A custom tool" }));

// tool_choice.
for (const [name, choice] of [
  ["auto", "auto"],
  ["none", "none"],
  ["required", "required"],
  ["unknown-string", "whatever"],
  ["function", { type: "function", function: { name: "weather" } }],
  ["function-without-name", { type: "function", function: {} }],
  ["object-auto", { type: "auto" }],
  ["object-none", { type: "none" }],
  ["object-any", { type: "any" }],
  ["object-required", { type: "required" }],
  ["object-tool", { type: "tool", name: "weather" }],
  ["object-tool-without-name", { type: "tool" }],
  ["object-unknown", { type: "weird" }],
  ["untyped-function", { function: { name: "weather" } }],
  ["empty-object", {}],
]) {
  req(`tool-choice-${name}`, OLD, { messages: hello, tools: [weatherTool], tool_choice: choice });
}
req("tool-choice-without-tools", OLD, { messages: hello, tool_choice: "required" });

// ---------------------------------------------------------------- response

const responses = [];
function res(name, body, chat) {
  const translated = translateNonStreamingResponse(clone(body), "claude", "openai");
  // The translator keeps a few Claude spellings; the client reads the answer
  // after the sanitizer normalised the finish reason and the usage fields.
  const sanitized = clone(sanitizeOpenAIResponse(clone(translated), {
    stripReasoning: isStripReasoningRequested(chat?.headers),
    parseTextualReasoningTags: shouldParseTextualReasoningTags(chat?.provider, chat?.model),
  }));
  delete sanitized.created;
  responses.push({ name, body, out: sanitized, chat });
}
const usage = { input_tokens: 7, output_tokens: 4 };
const answer = (extra) => ({ id: "msg_123", type: "message", role: "assistant", model: "claude-target", content: [{ type: "text", text: "Hello" }], stop_reason: "end_turn", stop_sequence: null, usage, ...extra });

res("text", answer({}));
res("text-two-blocks", answer({ content: [{ type: "text", text: "Hel" }, { type: "text", text: "lo" }] }));
res("text-and-tool", answer({ content: [{ type: "text", text: "Checking" }, { type: "tool_use", id: "toolu_2", name: "weather", input: { city: "Rome" } }], stop_reason: "tool_use" }));
res("tool-only", answer({ content: [{ type: "tool_use", id: "toolu_2", name: "weather", input: { city: "Rome" } }], stop_reason: "tool_use" }));
res("two-tools", answer({ content: [{ type: "tool_use", id: "toolu_1", name: "weather", input: { city: "Rome" } }, { type: "tool_use", id: "toolu_2", name: "clock", input: {} }], stop_reason: "tool_use" }));
res("tool-without-input", answer({ content: [{ type: "tool_use", id: "toolu_1", name: "clock" }], stop_reason: "tool_use" }));
res("tool-with-end-turn", answer({ content: [{ type: "tool_use", id: "toolu_1", name: "clock", input: {} }], stop_reason: "end_turn" }));
res("thinking-and-text", answer({ content: [{ type: "thinking", thinking: "Let me think", signature: SIGNATURE }, { type: "text", text: "Answer" }] }));
res("thinking-two-blocks", answer({ content: [{ type: "thinking", thinking: "A", signature: SIGNATURE }, { type: "thinking", thinking: "B", signature: SIGNATURE }, { type: "text", text: "Answer" }] }));
res("thinking-only", answer({ content: [{ type: "thinking", thinking: "Only thought", signature: SIGNATURE }], stop_reason: "max_tokens" }));
res("thinking-and-tool", answer({ content: [{ type: "thinking", thinking: "Need a tool", signature: SIGNATURE }, { type: "tool_use", id: "toolu_1", name: "clock", input: {} }], stop_reason: "tool_use" }));
res("redacted-thinking", answer({ content: [{ type: "redacted_thinking", data: "ZGF0YQ==" }, { type: "text", text: "Answer" }] }));
res("citations", answer({ content: [{ type: "text", text: "Cited", citations: [{ type: "char_location", cited_text: "x", document_index: 0 }] }] }));
res("server-tool-blocks", answer({ content: [{ type: "server_tool_use", id: "srvtoolu_1", name: "web_search", input: { query: "x" } }, { type: "web_search_tool_result", tool_use_id: "srvtoolu_1", content: [] }, { type: "text", text: "Found" }] }));
for (const reason of ["end_turn", "max_tokens", "stop_sequence", "tool_use", "refusal", "pause_turn", "model_context_window_exceeded", "SAFETY", "weird_reason", null]) {
  res(`stop-${reason}`, answer({ stop_reason: reason }));
}
res("empty-content-max-tokens", answer({ content: [], stop_reason: "max_tokens" }));
res("empty-content-end-turn", answer({ content: [], stop_reason: "end_turn" }));
res("no-stop-reason-key", (() => { const value = answer({}); delete value.stop_reason; return value; })());
res("usage-cache-read", answer({ usage: { input_tokens: 7, cache_read_input_tokens: 3, output_tokens: 4 } }));
res("usage-cache-creation", answer({ usage: { input_tokens: 7, cache_creation_input_tokens: 2, output_tokens: 4 } }));
res("usage-cache-both", answer({ usage: { input_tokens: 7, cache_creation_input_tokens: 2, cache_read_input_tokens: 3, output_tokens: 4 } }));
res("usage-cache-zero", answer({ usage: { input_tokens: 7, cache_creation_input_tokens: 0, cache_read_input_tokens: 0, output_tokens: 4 } }));
res("usage-cache-null", answer({ usage: { input_tokens: 7, cache_creation_input_tokens: null, cache_read_input_tokens: null, output_tokens: 4 } }));
res("usage-thinking-tokens", answer({ usage: { input_tokens: 7, output_tokens: 40, output_tokens_details: { thinking_tokens: 30 } } }));
res("usage-server-tool", answer({ usage: { input_tokens: 7, output_tokens: 4, server_tool_use: { web_search_requests: 1 }, service_tier: "standard", cache_creation: { ephemeral_5m_input_tokens: 0, ephemeral_1h_input_tokens: 0 } } }));
res("usage-missing", (() => { const value = answer({}); delete value.usage; return value; })());
res("usage-empty", answer({ usage: {} }));
res("usage-output-only", answer({ usage: { output_tokens: 4 } }));
res("id-missing-model-missing", (() => { const value = answer({}); delete value.model; return value; })());

// The routed client stage uses the selected provider/model as well as the
// upstream model read by translateNonStreamingResponse itself.
const m3 = { provider: "minimax-cn", model: "MiniMax-M3" };
const generic = { provider: "claude", model: OLD };
const tags = "  <think>first</think> <THOUGHT a='b'> second </THOUGHT>  Answer  ";
const taggedText = (text) => ({ type: "text", text });
const structured = { type: "thinking", thinking: "native", signature: SIGNATURE };
res("chat-preserve-literal-tags", answer({ content: [taggedText(tags)] }), generic);
res("chat-m3-multiple", answer({ content: [taggedText(tags)] }), m3);
res("chat-native-plus-inline", answer({ model: m3.model, content: [structured, taggedText(tags)] }), m3);
res("chat-native-precedes-route-tags", answer({ content: [structured, taggedText(tags)] }), m3);
res("chat-unterminated", answer({ content: [taggedText("§12§ <thinking>尾巴")] }), m3);
res("chat-content-prefix", answer({ content: [taggedText("plan</think> <content>answer</content>")] }), m3);
res("chat-move-prefix", answer({ content: [taggedText("prefix <internal_thought>notes</internal_thought> <content>answer")] }), m3);
res("chat-generic-joiners", answer({ content: [taggedText(" \u200bA\u200dB\n\n\n👩‍💻 (prior reasoning summary unavailable)end ")] }), generic);
res("chat-internal-envelope", answer({ content: [taggedText('A to=functions.read {"body":{"brace":"}"}} B')] }), generic);
res("chat-replay-sentinel", answer({ content: [{ ...structured, thinking: "(prior reasoning summary unavailable)" }, taggedText("OK")] }), generic);
res("chat-tool-joiners", answer({ content: [{ type: "tool_use", id: "t", name: "clock", input: { text: "A\u200bB 👩‍💻" } }], stop_reason: "tool_use" }), generic);
res("chat-strip-reasoning", answer({ content: [taggedText(tags)] }), { ...m3, headers: { "x-omniroute-strip-reasoning": " YES " } });
res("chat-keep-reasoning", answer({ content: [structured] }), { ...generic, headers: { "x-omniroute-strip-reasoning": "on" } });

// ---------------------------------------------------------------- stream

const streams = [];
function sse(name, events, chat) {
  // The base state of the legacy `initState` (translator/index.ts, which is too
  // heavy to import here).
  const state = { messageId: null, model: null, textBlockStarted: false, thinkingBlockStarted: false, inThinkingBlock: false, currentBlockIndex: null, toolCalls: new Map(), finishReason: null, finishReasonSent: false, usage: null, contentBlockIndex: -1, requestedThinking: false };
  // Chat Completions clients get no `</think>` content marker by default
  // (legacy `resolveSuppressThinkClose`).
  state.provider = chat?.provider;
  state.suppressThinkClose = resolveSuppressThinkClose({
    clientResponseFormat: "openai",
    thinkingMarkerHeader: chat?.headers?.["x-omniroute-thinking-marker"],
  });
  const chunks = [];
  for (const event of events) {
    const produced = claudeToOpenAIResponse(clone(event), state);
    for (const chunk of produced ?? []) {
      const copy = clone(chat ? sanitizeStreamingChunk(chunk) : chunk);
      if (chat && !hasValuableContent(copy, "openai")) continue;
      delete copy.created;
      chunks.push(copy);
    }
  }
  streams.push({ name, events, chunks, chat });
}
const start = (usageStart = { input_tokens: 5, output_tokens: 1 }) => ({ type: "message_start", message: { id: "msg_1", type: "message", role: "assistant", model: "claude-target", content: [], stop_reason: null, usage: usageStart } });
const blockStart = (index, block) => ({ type: "content_block_start", index, content_block: block });
const textDelta = (index, text) => ({ type: "content_block_delta", index, delta: { type: "text_delta", text } });
const thinkingDelta = (index, thinking) => ({ type: "content_block_delta", index, delta: { type: "thinking_delta", thinking } });
const signatureDelta = (index) => ({ type: "content_block_delta", index, delta: { type: "signature_delta", signature: SIGNATURE } });
const jsonDelta = (index, partial) => ({ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: partial } });
const blockStop = (index) => ({ type: "content_block_stop", index });
const messageDelta = (reason, usageDelta = { output_tokens: 3 }, extra = {}) => ({ type: "message_delta", delta: { stop_reason: reason, stop_sequence: null, ...extra }, usage: usageDelta });
const stop = { type: "message_stop" };
const ping = { type: "ping" };
const toolStart = (index, id, name) => blockStart(index, { type: "tool_use", id, name, input: {} });

sse("text", [start(), blockStart(0, { type: "text", text: "" }), ping, textDelta(0, "Hel"), textDelta(0, "lo"), blockStop(0), messageDelta("end_turn"), stop]);
sse("text-empty-delta", [start(), blockStart(0, { type: "text", text: "" }), textDelta(0, ""), textDelta(0, "x"), blockStop(0), messageDelta("end_turn"), stop]);
sse("text-in-block-start", [start(), blockStart(0, { type: "text", text: "preloaded" }), textDelta(0, "x"), blockStop(0), messageDelta("end_turn"), stop]);
sse("tool", [start(), toolStart(0, "toolu_1", "weather"), jsonDelta(0, ""), jsonDelta(0, '{"city":'), jsonDelta(0, '"Rome"}'), blockStop(0), messageDelta("tool_use"), stop]);
sse("text-then-two-tools", [
  start(),
  blockStart(0, { type: "text", text: "" }),
  textDelta(0, "Checking"),
  blockStop(0),
  toolStart(1, "toolu_1", "weather"),
  jsonDelta(1, '{"city":"Rome"}'),
  blockStop(1),
  toolStart(3, "toolu_2", "weather"),
  jsonDelta(3, '{"city":"Paris"}'),
  blockStop(3),
  messageDelta("tool_use"),
  stop,
]);
sse("interleaved-tools", [start(), toolStart(0, "toolu_1", "a"), toolStart(1, "toolu_2", "b"), jsonDelta(1, '{"y":2}'), jsonDelta(0, '{"x":1}'), blockStop(0), blockStop(1), messageDelta("tool_use"), stop]);
sse("tool-truncated-arguments", [start(), toolStart(0, "toolu_1", "write"), jsonDelta(0, '{"text":"unfinished'), blockStop(0), messageDelta("max_tokens"), stop]);
sse("delta-for-unknown-tool", [start(), jsonDelta(4, '{"x":1}'), blockStart(0, { type: "text", text: "" }), textDelta(0, "ok"), blockStop(0), messageDelta("end_turn"), stop]);
sse("thinking-then-text", [
  start(),
  blockStart(0, { type: "thinking", thinking: "", signature: "" }),
  thinkingDelta(0, "Let me "),
  thinkingDelta(0, "think"),
  thinkingDelta(0, ""),
  signatureDelta(0),
  blockStop(0),
  blockStart(1, { type: "text", text: "" }),
  textDelta(1, "Answer"),
  blockStop(1),
  messageDelta("end_turn", { output_tokens: 40, output_tokens_details: { thinking_tokens: 30 } }),
  stop,
]);
sse("thinking-then-tool", [start(), blockStart(0, { type: "thinking", thinking: "" }), thinkingDelta(0, "Need a tool"), blockStop(0), toolStart(1, "toolu_1", "clock"), jsonDelta(1, '{"tz":"UTC"}'), blockStop(1), messageDelta("tool_use"), stop]);
sse("thinking-only", [start(), blockStart(0, { type: "thinking", thinking: "" }), thinkingDelta(0, "Only thought"), blockStop(0), messageDelta("max_tokens"), stop]);
sse("redacted-thinking", [start(), blockStart(0, { type: "redacted_thinking", data: "ZGF0YQ==" }), blockStop(0), blockStart(1, { type: "text", text: "" }), textDelta(1, "Answer"), blockStop(1), messageDelta("end_turn"), stop]);
sse("server-tool-blocks", [start(), blockStart(0, { type: "server_tool_use", id: "srvtoolu_1", name: "web_search", input: {} }), jsonDelta(0, '{"query":"x"}'), blockStop(0), blockStart(1, { type: "web_search_tool_result", tool_use_id: "srvtoolu_1", content: [] }), blockStop(1), blockStart(2, { type: "text", text: "" }), textDelta(2, "Found"), { type: "content_block_delta", index: 2, delta: { type: "citations_delta", citation: { type: "web_search_result_location", url: "https://example.com" } } }, blockStop(2), messageDelta("end_turn"), stop]);
for (const reason of ["end_turn", "max_tokens", "stop_sequence", "tool_use", "pause_turn", "model_context_window_exceeded", "weird_reason"]) {
  sse(`stop-${reason}`, [start(), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), messageDelta(reason), stop]);
}
sse("refusal", [start(), blockStart(0, { type: "text", text: "" }), textDelta(0, "I"), blockStop(0), messageDelta("refusal", { output_tokens: 3 }, { stop_details: { type: "refusal", category: "cyber", explanation: "This request was declined." } }), stop]);
sse("refusal-without-explanation", [start(), messageDelta("refusal", { output_tokens: 1 }, { stop_details: { type: "refusal", explanation: "   " } }), stop]);
sse("no-stop-reason-text", [start(), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), { type: "message_delta", delta: {}, usage: { output_tokens: 2 } }, stop]);
sse("no-stop-reason-tool", [start(), toolStart(0, "toolu_1", "clock"), jsonDelta(0, '{"tz":"UTC"}'), blockStop(0), stop]);
sse("no-message-delta", [start(), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), stop]);
sse("usage-cache", [start({ input_tokens: 5, cache_creation_input_tokens: 2, cache_read_input_tokens: 3, output_tokens: 1 }), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), messageDelta("end_turn", { output_tokens: 3 }), stop]);
sse("usage-cache-in-delta", [start({ input_tokens: 5, output_tokens: 1 }), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), messageDelta("end_turn", { input_tokens: 9, cache_creation_input_tokens: 4, cache_read_input_tokens: 6, output_tokens: 3 }), stop]);
sse("usage-delta-keeps-start-cache", [start({ input_tokens: 5, cache_read_input_tokens: 3, output_tokens: 1 }), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), messageDelta("end_turn", { input_tokens: 0, output_tokens: 3 }), stop]);
sse("usage-start-zero", [start({ input_tokens: 0, output_tokens: 0 }), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), messageDelta("end_turn", { output_tokens: 3 }), stop]);
sse("usage-absent", [{ type: "message_start", message: { id: "msg_1", model: "claude-target" } }, blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), { type: "message_delta", delta: { stop_reason: "end_turn" } }, stop]);
sse("usage-openai-names-in-start", [start({ prompt_tokens: 8, completion_tokens: 2 }), blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), messageDelta("end_turn", { output_tokens: 3 }), stop]);
sse("unknown-events", [start(), { type: "unknown_event", data: 1 }, blockStart(0, { type: "text", text: "" }), textDelta(0, "x"), blockStop(0), messageDelta("end_turn"), { type: "another" }, stop]);

// The Chat client sees chunks after sanitizeStreamingChunk and hasValuableContent.
const marker = (value) => ({ ...generic, headers: { "x-omniroute-thinking-marker": value } });
const marked = [start(), blockStart(0, { type: "thinking", thinking: "" }), thinkingDelta(0, "plan"), blockStop(0)];
const reply = [blockStart(1, { type: "text", text: "" }), textDelta(1, "A"), textDelta(1, " B"), blockStop(1), messageDelta("end_turn"), stop];
for (const value of ["on", "1", "TRUE", " keep ", "off", "yes"]) sse("chat-marker-" + value.trim(), [...marked, ...reply], marker(value));
sse("chat-marker-default", [...marked, ...reply], generic);
sse("chat-marker-thinking-only", [...marked, messageDelta("max_tokens"), stop], marker("on"));
sse("chat-marker-tool", [...marked, toolStart(1, "t", "clock"), jsonDelta(1, '{"a":"A\u200bB"}'), blockStop(1), messageDelta("tool_use"), stop], marker("on"));
const inline = (parts) => {
  const first = start();
  first.message.model = m3.model;
  return [first, blockStart(0, { type: "text", text: "" }), ...parts.map((part) => textDelta(0, part)), blockStop(0), messageDelta("end_turn"), stop];
};
sse("chat-m3-split", inline(["<th", "ink>why", " so?", "</thin", "k>Answer goes ", "here"]), m3);
sse("chat-m3-tail", inline(["<think>", "abc"]), m3);
sse("chat-m3-double", inline(["<think>one</think>A<think>two</think>B"]), m3);
sse("chat-m3-partial", inline(["write <thi", "s example <th"]), m3);
sse("chat-agy-bypass", inline(["<think>visible</think>A"]), { provider: "agy" });
sse("chat-delta-cleanup", [start(), blockStart(0, { type: "thinking", thinking: "" }), thinkingDelta(0, "a\u200db"), blockStop(0), textDelta(1, " A\u200bB\n\n\n👩‍💻 "), blockStop(1), messageDelta("end_turn"), stop], generic);

// Exercise the actual routed translation, including the provider-aware
// defaults before prepareClaudeRequest and its cache policy afterwards.
const prepared = [];
function routed(name, provider, body, mode = "auto", cli = false) {
  globalThis.__anthropicTranslationCap = null;
  const preserve = shouldPreserveCacheControl({
    userAgent: cli ? "claude-cli/1.0" : "sdk",
    isCombo: false,
    targetProvider: provider,
    targetFormat: "claude",
    settings: { alwaysPreserveClientCache: mode },
  });
  const translated = openaiToClaudeRequest(SONNET, clone(body), body.stream === true, { _provider: provider });
  delete translated._toolNameMap;
  const result = prepareClaudeRequest(translated, provider, preserve, SONNET, {
    fallbackToHeuristicWhenNoMarkers: true,
  });
  prepared.push({ name, provider, model: SONNET, body, mode, cli, out: clone(result) });
}
const history = [
  { role: "user", content: "first" }, { role: "assistant", content: "one" },
  { role: "user", content: "second" }, { role: "assistant", content: "two" },
  { role: "user", content: "third" },
];
const cacheBody = {
  system: [{ type: "text", text: "earlier", cache_control: { type: "ephemeral", ttl: "1h" } }],
  messages: [{ role: "system", content: "rules" }, ...history],
  tools: [weatherTool, { name: "clock" }],
};
for (const provider of ["claude", "anthropic-compatible-team", "vertex", "vertex-partner", "kimi-coding", "opencode-go"]) {
  routed(`${provider}-default`, provider, cacheBody);
  routed(`${provider}-preserve`, provider, cacheBody, "always");
}
routed("claude-auto-cli", "claude", cacheBody, "auto", true);
routed("vertex-auto-cli", "vertex", cacheBody, "auto", true);
routed("claude-never-cli", "claude", cacheBody, "never", true);
routed("claude-no-markers", "claude", { system: "rules", messages: hello }, "always");
routed("vertex-no-markers", "vertex", { system: "rules", messages: hello }, "always");
routed("claude-history", "claude", { messages: history, stream: true });
routed("claude-tool-result", "claude", {
  messages: [
    ...hello,
    { role: "assistant", tool_calls: [{ id: "call_1", type: "function", function: { name: "weather", arguments: "{}" } }] },
    { role: "tool", tool_call_id: "call_1", content: "clear" },
  ],
  tools: [weatherTool],
});

writeFileSync(out, `${JSON.stringify({ requests, responses, streams, prepared })}\n`);
console.log(`anthropic-translation: ${requests.length} requests, ${responses.length} responses, ${streams.length} streams, ${prepared.length} prepared requests`);
