// Run with node --import tsx, the legacy checkout URL and the destination file.
// The public Gemini SDK path uses this converter for JSON and Chat SSE.
import { writeFileSync } from "node:fs";

const root = new URL(process.argv[2].replace(/\/?$/, "/"));
const legacy = await import(new URL("open-sse/translator/response/openai-to-gemini-sse.ts", root));
const { convertOpenAIResponseToGemini, openAIChunkToGeminiChunk } = legacy.default ?? legacy;
const fallback = "public-model";
const usage = {
  prompt_tokens: 8, completion_tokens: 5, total_tokens: 13,
  completion_tokens_details: { reasoning_tokens: 2 },
};
const call = (index, name, args) => ({ index, function: { name, arguments: args } });
const whole = [];
for (const [message, finish_reason, extra] of [
  [{ content: "Olá 🌱" }, "stop", {}],
  [{ reasoning_content: "reason", content: "ok" }, "length", { usage, model: "upstream" }],
  [{ content: null }, "content_filter", { usage: {} }],
  [{ reasoning_content: "thinking" }, null, {}],
  [{ tool_calls: [call(0, "time", "{}"), call(1, "city", '{"q":"SP"}')] }, "tool_calls", { usage }],
  [{ content:"ok", tool_calls:[call(0, "invalid", "{")] }, "tool_calls", {}],
  [{ content:"x" }, "unknown", { usage: { total_tokens: 12 } }],
]) {
  const input = { choices:[{message,finish_reason}], ...extra };
  const response = await convertOpenAIResponseToGemini(Response.json(input), fallback);
  whole.push({ input, expected:await response.json() });
}

const chunk = (delta, finish_reason=null, extra={}) => ({choices:[{delta,finish_reason}], ...extra});
const streams = [];
for (const input of [
  [chunk({role:"assistant"}),chunk({reasoning_content:"thinking"}),chunk({content:"hello"}),chunk({},"stop",{usage})],
  [chunk({content:"truncated"},"length",{usage,model:"other"})],
  [chunk({},"content_filter")],
  [chunk({tool_calls:[call(1,"sec","{"),call(0,"first","{}")]}),
   chunk({tool_calls:[call(1,"ond",'"a":1}')]}),chunk({},"tool_calls",{usage})],
  [chunk({content:"Olá",reasoning_content:"thought",tool_calls:[call(0,"ask","{")]}),chunk({},"tool_calls")],
]) {
  const state={};
  const expected=input.map(event=>openAIChunkToGeminiChunk(event,fallback,state)).filter(Boolean);
  streams.push({input,expected});
}
writeFileSync(process.argv[3], JSON.stringify({fallback,whole,streams})+"\n");
