// Regenerate with node scripts/legacy-oracle/run-oracle.mjs claude-textual-tools
// Only the last OpenAI JSON sanitization step is exercised here. Provider
// translation has its own oracle and streaming uses a different contract.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [, , root, output] = process.argv;
const module = pathToFileURL(join(root, "open-sse/handlers/responseSanitizer.ts")).href;
const { sanitizeOpenAIResponse } = await import(module);
const native = [{id:"call_native",type:"function",function:{name:"lookup",arguments:"{}"}}];
const messages = [
  { content: '[Tool call: lookup]\nArguments: {"city":"Recife"}' },
  { content: '(empty)[Tool call: lookup]\nArguments: {}' },
  { content: '[Tool call: lookup]\r\nArguments: {"city":"Z\u200bürich","nested":{"value":"می\u200cروم"}}' },
  { content: '[Tool call: lookup]\nArguments: {"city":"Recife"}', reasoning_content: "prior thought" },
  { content: '[Tool call: lookup]\nArguments: {"city":"Recife"}', tool_calls: native },
  { content: 'What does "[Tool call:" mean?' },
  { content: '[Tool call: lookup] Arguments: {}' },
];
const rows = messages.map((message) => {
  const input = { index:0, message:{role:"assistant",...message}, finish_reason:message.tool_calls?"tool_calls":"stop" };
  const choice = sanitizeOpenAIResponse({ choices: [structuredClone(input)] }).choices[0];
  for (const tool of choice.message.tool_calls ?? []) {
    if (/^call_\d+_0$/.test(tool.id)) tool.id = "call_TIMESTAMP_0";
    tool.function.arguments = JSON.parse(tool.function.arguments);
  }
  return { input, expected: choice };
});
writeFileSync(output, JSON.stringify(rows) + "\n");
