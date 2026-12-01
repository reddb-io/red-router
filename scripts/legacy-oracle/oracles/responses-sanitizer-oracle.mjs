// Legacy responsesInputSanitizer.ts: sanitizeCodexResponsesInput for a native
// Codex passthrough and a translated request, and sanitizeResponsesInputItems
// with its defaults. The module imports only responsesItemId.ts, so Node's own
// type stripping loads it without hooks. Objects that the legacy code
// stringifies (agent message context and bodies) keep one key each: serde_json
// sorts keys.
import { writeFileSync } from "node:fs";
const m = await import(process.argv[2]);
const uuid = "0f8fad5b-d9cb-469f-a165-70867728950e";
const inputs = [
  [],
  ["plain string item", 7, null],
  [{ type: "message", role: "user", id: "msg_1", content: [{ type: "input_text", text: "hi" }] }],
  [{ type: "message", role: "user", id: "fc_wrong", content: "text" }],
  [{ type: "message", role: "user", id: null, content: [] }],
  [{ type: "message", role: "user", id: 42, content: [] }],
  [{ type: "function_call", id: "fc_ok", call_id: "c1", name: "get.weather now", arguments: "{}" }],
  [{ type: "function_call", id: "msg_bad", call_id: "c1", name: "ok_name", arguments: "{}" }],
  [{ type: "function_call_output", id: "resp_x", call_id: "c1", name: "", output: "x" }],
  [{ type: "function_call_output", id: "zz_1", call_id: "c1", name: "a😀b", output: "x" }],
  [{ type: "function_call", call_id: "c2", name: "x".repeat(140), arguments: "{}" }],
  [{ type: "reasoning", id: "rs_abc", summary: [] }],
  [{ type: "reasoning", id: `rs_${uuid}`, encrypted_content: "gAAA" }],
  [{ type: "reasoning", id: `RS_${uuid.toUpperCase()}`, summary: [] }],
  [{ type: "reasoning", id: "tco_123", summary: [] }],
  [{ type: "reasoning", id: "rs_keep", encrypted_content: "tco_blob" }],
  [{ type: "reasoning", encrypted_content: "gAAAA", summary: [] }],
  [{ type: "custom_tool_call", id: "ctc_1", call_id: "x", name: "bad name!" }],
  [{ type: "web_search_call", id: "ws_1" }, { type: "web_search_call", id: "resp_ok" }],
  [
    {
      role: "user",
      content: [
        { type: "image_url", image_url: { url: "https://x/a.png", detail: "high" } },
        { type: "image_url", image_url: "https://x/b.png" },
        { type: "image_url", image_url: {} },
        { type: "input_image", image_url: "https://x/c.png" },
        "bare string part",
        { type: "input_text", text: "t" },
      ],
    },
  ],
  [
    {
      type: "message",
      role: "Assistant",
      content: [
        { type: "image_url", image_url: { url: "https://x/a.png", detail: "low" } },
        { type: "image_url", image_url: null },
        { type: "input_image", image_url: { url: "https://x/d.png" } },
        { type: "input_image" },
        { type: "output_text", text: "ok" },
      ],
    },
  ],
  [{ type: "message", role: "assistant", phase: "commentary", content: [{ type: "output_text", text: "thinking" }] }],
  [{ type: "message", role: "assistant", phase: " Commentary ", content: [] }],
  [{ type: "message", role: "assistant", phase: "final_answer", content: [{ type: "output_text", text: "done" }] }],
  [{ role: "assistant", phase: "commentary", content: "no type" }],
  [{ type: "", role: "assistant", phase: "commentary", content: [] }],
  [{ type: "function_call", role: "assistant", phase: "commentary", name: "f", call_id: "c" }],
  [{ role: "system", content: [{ type: "image_url", image_url: { url: "u" } }] }],
  [
    {
      type: "function_call_output",
      call_id: "c1",
      output: [
        { type: "output_text", text: "out", annotations: [], logprobs: [], obfuscation: "x" },
        { type: "refusal", refusal: "no way" },
        { type: "refusal", refusal: 5 },
        { type: "output_text", text: 3, refusal: "r" },
        { type: "image_url", image_url: { url: "https://x/e.png", detail: "auto" } },
        { type: "input_image", image_url: "https://x/f.png" },
        "raw string",
      ],
    },
  ],
  [{ type: "function_call_output", call_id: "c1", output: "plain output" }],
  [{ type: "agent_message", author: "parent", recipient: "child", content: "do the task" }],
  [{ type: "agent_message", id: "msg_agent", author: "child", content: ["one", { type: "output_text", text: "two" }, { type: "text", text: 3 }, { type: "encrypted_content", data: "zzz" }, { type: "image_url", image_url: { url: "https://x/g.png" } }, { type: "input_image", image_url: "https://x/h.png" }, { type: "other", value: 1 }, 9, null] }],
  [{ role: "agent_message", recipient: null, content: { note: "object body" } }],
  [{ type: "agent_message" }],
  [{ type: "agent_message", author: "a", recipient: "b", content: 12 }],
  [{ type: "agent_message", author: "a", content: true }],
  [{ type: "message", role: "user", content: [{ type: "input_text", text: "a" }] }, { type: "reasoning", id: `rs_${uuid}` }, { type: "message", role: "assistant", phase: "commentary", content: [] }, { type: "agent_message", author: "p", content: "x" }],
];
const out = inputs.map((input) => {
  const native = { input: structuredClone(input) };
  m.sanitizeCodexResponsesInput(native, true);
  const translated = { input: structuredClone(input) };
  m.sanitizeCodexResponsesInput(translated, false);
  return { input, native: native.input, translated: translated.input, shared: m.sanitizeResponsesInputItems(structuredClone(input)) };
});
writeFileSync(process.argv[3], JSON.stringify(out));
console.log("ok", out.length);
