// PII masking: src/shared/utils/inputSanitizer.ts (processPII), src/lib/piiSanitizer.ts
// (sanitizePII, sanitizePIIResponse) and src/lib/guardrails/piiMasker.ts (preCall, postCall),
// pinned for rust/red-routerd/src/guardrail_pii.rs.
import { writeFileSync } from "node:fs";

process.env.PII_RESPONSE_SANITIZATION = "true";
process.env.PII_REDACTION_ENABLED = "true";
delete process.env.PII_RESPONSE_SANITIZATION_MODE;
const quiet = () => {};
console.warn = quiet;
console.error = quiet;

const input = await import(`${process.argv[2]}/src/shared/utils/inputSanitizer.ts`);
const output = await import(`${process.argv[2]}/src/lib/piiSanitizer.ts`);
const masker = await import(`${process.argv[2]}/src/lib/guardrails/piiMasker.ts`);
const clean = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));

const texts = [
  "",
  "nothing to see here",
  "mail me at john.doe+tag@example.co.uk today",
  "j​ohn@exa‍mple.com and soft­hyphen",
  "emoji 😀 then john@example.com and 😀 again 123-45-6789",
  "ssn 123-45-6789, not 123-45-67890",
  "cards 4111 1111 1111 1111 / 4111-1111-1111-1112 / 378282246310005 / 3782 822463 10005",
  "phone (555) 123-4567 and +1 555.123.4567 and 5551234567",
  "br (11) 98765-4321, +55 11 3456-7890, 11987654321",
  "cpf 529.982.247-25 and 52998224725 and 111.111.111-11 and 123.456.789-00",
  "cnpj 11.222.333/0001-81 and 11222333000181 and 11.222.333/0001-82",
  "ip 192.168.0.1 and 999.1.1.1 and v1.2.3.4",
  "v6 2001:0db8:85a3:0000:0000:8a2e:0370:7334 and fe80::1 and :: and 1::2:3 and 2001:db8::",
  "aws AKIAIOSFODNN7EXAMPLE and AKIAIOSFODNN7EXAMPLEX",
  "keys sk-abcdefghijklmnopqrstuvwxyz api_ABCDEFGHIJKLMNOPQRSTUV TOKEN-abcdefghijklmnopqrst1234",
  "joined a@b.cc,c@d.ee;x@y.zz",
  "end with john@example.com",
  "end with 4111 1111 1111",
  "trailing ssn 123-45-678",
  "x".repeat(150) + "@example.com",
  "word" + "a".repeat(120) + "@example.com",
  "phone 0800 123 4567 and 12345678901234",
  "tel:+15551234567 and 1-800-555-0199",
  "cpf in a URL https://x.test/?cpf=52998224725&mail=a@b.io",
  "ГОСТ ü 中文 user@例え.jp john@example.com",
];

const process_pii = texts.map((text) => [text, clean(input.processPII(text, true))]);
const detect_only = texts.slice(0, 8).map((text) => [text, clean(input.processPII(text, false))]);

const sanitize = [];
for (const text of texts) {
  sanitize.push([text, false, clean(output.sanitizePII(text, false))]);
  sanitize.push([text, true, clean(output.sanitizePII(text, true))]);
}
const modes = [];
for (const mode of ["warn", "off", "false", "bogus", "block"]) {
  process.env.PII_RESPONSE_SANITIZATION_MODE = mode;
  for (const text of [texts[2], texts[1]]) {
    let result;
    try {
      result = clean(output.sanitizePII(text, false));
    } catch (error) {
      result = { thrown: error.message };
    }
    modes.push([mode, text, result]);
  }
}
delete process.env.PII_RESPONSE_SANITIZATION_MODE;

const guardrail = new masker.PIIMaskerGuardrail();
const requests = [
  { messages: [{ role: "user", content: "mail john@example.com" }] },
  { system: "ssn 123-45-6789", messages: [{ role: "user", content: [{ type: "text", text: "card 4111 1111 1111 1111" }, { type: "image_url", image_url: { url: "x" } }, "cpf 529.982.247-25"] }] },
  { system: [{ type: "text", text: "a@b.io" }, "plain c@d.io"], messages: [] },
  { messages: [{ role: "user", content: [{ type: "tool_result", tool_use_id: "t", content: [{ type: "text", text: "leak e@f.io" }, { type: "text", content: "nested g@h.io" }] }] }] },
  { input: ["x@y.io", { role: "user", content: "z@w.io" }, { type: "message", text: "q@r.io" }, 5] },
  { input: "single a@b.io" },
  { prompt: "complete a@b.io" },
  { prompt: ["one a@b.io", 3] },
  { messages: [{ role: "user", content: "nothing here" }] },
  { messages: [{ role: "user", content: "ip 10.0.0.1 only" }] },
  [1, 2],
  null,
];
const pre = [];
for (const enabled of ["true", "false"]) {
  process.env.PII_REDACTION_ENABLED = enabled;
  for (const payload of requests) pre.push([enabled, clean(payload), clean(await guardrail.preCall(payload, {}))]);
}
process.env.PII_REDACTION_ENABLED = "true";

const responses = [
  { id: "x", object: "chat.completion", model: "m", choices: [{ index: 0, message: { role: "assistant", content: "mail john@example.com" }, finish_reason: "stop" }] },
  { id: "john@example.com", model: "a@b.io", type: "message", role: "assistant", content: [{ type: "text", text: "ssn 123-45-6789" }], stop_reason: "end_turn" },
  { object: "response", output_text: "ip 192.168.1.1", output: [{ type: "message", content: [{ type: "output_text", text: "card 4111 1111 1111 1111" }] }] },
  { choices: [{ message: { content: "clean" } }], usage: { prompt_tokens: 1 } },
  { nested: { deep: [{ text: "x@y.io", number: 5, flag: true, nothing: null }] } },
  [1],
];
const post = [];
for (const mode of ["redact", "warn", "block"]) {
  process.env.PII_RESPONSE_SANITIZATION_MODE = mode;
  for (const response of responses) {
    let result;
    try {
      result = clean(await guardrail.postCall(response, {}));
    } catch (error) {
      result = { thrown: error.message };
    }
    post.push([mode, clean(response), result]);
  }
}

writeFileSync(
  process.argv[3],
  JSON.stringify({ process_pii, detect_only, sanitize, modes, pre, post }, null, 1) + "\n"
);

// Streaming: createPiiSseTransform over SSE streams cut into small chunks.
const { createPiiSseTransform } = await import(`${process.argv[2]}/src/lib/streamingPiiTransform.ts`);
const sse = (events) => events.map((e) => (typeof e === "string" ? e : `data: ${JSON.stringify(e)}`) + "\n\n").join("");
const chat = (content, extra = {}) => ({ id: "c", object: "chat.completion.chunk", model: "m", choices: [{ index: 0, delta: { content }, finish_reason: null, ...extra }] });
const long = "lorem ipsum ".repeat(30);
const streams = [
  ["chat", sse([chat("mail me at john.do"), chat("e@example.com please"), chat(" and 123-45-6789 ok"), { id: "c", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] }, "data: [DONE]"])],
  ["chat-long", sse([chat(long), chat("x john@example.com y "), chat(long), { choices: [{ index: 0, delta: {}, finish_reason: "stop" }] }, "data: [DONE]"])],
  ["chat-no-stop", sse([chat("tail with john@example.com"), "data: [DONE]"])],
  ["chat-eof", sse([chat("ends without done a@b.io")])],
  ["claude", "event: message_start\n" + sse([{ type: "message_start", message: { id: "m", role: "assistant", content: [] } }]) +
    "event: content_block_delta\n" + sse([{ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "ssn 123-45-" } }]) +
    "event: content_block_delta\n" + sse([{ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "6789 done" } }]) +
    "event: content_block_stop\n" + sse([{ type: "content_block_stop", index: 0 }]) +
    "event: message_stop\n" + sse([{ type: "message_stop" }])],
  ["responses", "event: response.output_text.delta\n" + sse([{ type: "response.output_text.delta", output_index: 0, delta: "ip 10.0.0.1 and " }]) +
    "event: response.output_text.delta\n" + sse([{ type: "response.output_text.delta", output_index: 0, delta: "a@b.io" }]) +
    "event: response.output_text.done\n" + sse([{ type: "response.output_text.done", output_index: 0, text: "ip 10.0.0.1 and a@b.io" }]) +
    "event: response.completed\n" + sse([{ type: "response.completed", response: { id: "r", status: "completed" } }])],
  ["gemini", sse([{ candidates: [{ index: 0, content: { parts: [{ text: "call 555-123-4567 now" }] } }] }, { candidates: [{ index: 0, content: { parts: [{ text: " bye" }] }, finishReason: "STOP" }] }])],
  ["plain", ": comment\r\nevent: ping\r\ndata: hello john@example.com\r\n\r\ndata: {broken\n\ndata: [DONE]\n\n"],
  ["reasoning-tools", sse([{ choices: [{ index: 0, delta: { reasoning_content: "think a@b.io", tool_calls: [{ index: 0, id: "t", type: "function", function: { name: "f", arguments: "{\"e\":\"a@b.io\"}" } }] } }] }, { choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }] }, "data: [DONE]"])],
  ["emoji", sse([chat("😀".repeat(120) + " mail a@b.io " + "😀".repeat(120)), { choices: [{ index: 0, delta: {}, finish_reason: "stop" }] }])],
];
async function runStream(text, size) {
  const bytes = new TextEncoder().encode(text);
  const chunks = [];
  for (let i = 0; i < bytes.length; i += size) chunks.push(bytes.slice(i, i + size));
  const source = new ReadableStream({ start(c) { for (const ch of chunks) c.enqueue(ch); c.close(); } });
  const reader = source.pipeThrough(createPiiSseTransform()).getReader();
  const decoder = new TextDecoder();
  let out = "";
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      out += decoder.decode(value, { stream: true });
    }
    return { output: out };
  } catch (error) {
    return { output: out, error: String(error?.message ?? error) };
  }
}
const stream = [];
for (const mode of ["redact", "warn", "block"]) {
  process.env.PII_RESPONSE_SANITIZATION_MODE = mode;
  for (const [name, text] of streams) {
    if (mode !== "redact" && !["chat", "claude"].includes(name)) continue;
    for (const size of [7, 4096]) stream.push([mode, name, size, text, await runStream(text, size)]);
  }
}
writeFileSync(process.argv[3].replace(/\.json$/, "_stream.json"), JSON.stringify({ stream }, null, 1) + "\n");
