// Legacy reasoningInputPolicy.ts evaluated from its source: the provider
// registry import is replaced by the table of registry entries that declare a
// reasoning transport (all "opaque"), and the responsesItemId import by its
// one-line body, so Node's own type stripping loads it without the registry.
// argv[2] is the legacy module path, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { tmpdir } from "node:os";
import { pathToFileURL } from "node:url";

const source = readFileSync(process.argv[2], "utf8");
const registry = `const REGISTRY = {
  "chatgpt-web-codex": { alias: "cgpt-codex", reasoningTransport: "opaque" },
  "chatgpt-web": { reasoningTransport: "opaque" },
  "codex-app-server": { alias: "cxa", reasoningTransport: "opaque" },
  codex: { alias: "cx", reasoningTransport: "opaque" },
  "grok-cli": { alias: "gc", reasoningTransport: "opaque" },
  "muse-code": { alias: "mc", reasoningTransport: "opaque" },
  openai: { alias: "openai", reasoningTransport: "opaque" },
  xai: { alias: "xai", reasoningTransport: "opaque" },
  "xai-oauth": { alias: "xao", reasoningTransport: "opaque" },
  gemini: {},
};`;
const replaced = source
  .replace('import { REGISTRY } from "../config/providerRegistry.ts";', registry)
  .replace(
    'import type { ReasoningTransport } from "../config/providerRegistry.ts";',
    'type ReasoningTransport = "plaintext" | "opaque";'
  )
  .replace(
    'import { isValidResponsesItemId } from "./responsesItemId.ts";',
    "function isValidResponsesItemId(id: unknown): id is string { return typeof id === \"string\"; }"
  );
if (/from "\.\.?\//.test(replaced)) throw new Error("an import was not replaced");
const copy = join(tmpdir(), "red-router-oracle", "reasoning-policy-copy.ts");
mkdirSync(dirname(copy), { recursive: true });
writeFileSync(copy, replaced);
const m = await import(pathToFileURL(copy).href);

const opaque = { type: "reasoning", id: "rs_1", encrypted_content: "gAAA", summary: [] };
const opaqueNoSummary = { type: "reasoning", id: "rs_2", encrypted_content: "gAAB" };
const plaintext = { type: "reasoning", id: "rs_3", content: [{ type: "reasoning_text", text: "think" }] };
const summaryOnly = { type: "reasoning", id: "rs_4", summary: [{ type: "summary_text", text: "s" }] };
const mixed = { type: "reasoning", id: "rs_5", encrypted_content: "gAAC", content: [{ type: "reasoning_text", text: "both" }], summary: [] };
const message = { type: "message", id: "msg_1", role: "user", content: [{ type: "input_text", text: "hi" }] };
const call = { type: "function_call", id: "fc_1", call_id: "c1", name: "f", arguments: "{}" };
const responsesInputs = [
  [],
  [message],
  [message, opaque],
  [message, opaqueNoSummary],
  [message, plaintext],
  [message, summaryOnly],
  [message, mixed],
  [message, opaque, plaintext],
  ["a string item", { type: "item_reference", id: "ref" }, 7, null, call],
  [{ type: "reasoning", id: null, encrypted_content: "gAAD" }],
  [{ type: "reasoning", signature: null }],
  [{ type: "reasoning", format: "x", content: [{ type: "reasoning_text", text: "  " }] }],
  [{ type: "reasoning", encrypted_content: "", summary_text: "t" }],
  [{ type: "reasoning", id: 9, content: [{ type: "reasoning_text", text: "p" }, { type: "other" }] }],
  [{ type: "reasoning", content: [{ type: "reasoning_text", text: "only" }], data: "d" }],
];
const responsesBodies = [];
for (const input of responsesInputs) {
  responsesBodies.push({ input });
  responsesBodies.push({ input, store: false });
}
responsesBodies.push({ model: "m" });
responsesBodies.push({ input: "plain" });

const assistant = (extra) => ({ role: "assistant", content: "ok", ...extra });
const chatMessages = [
  [{ role: "user", content: "hi" }],
  [assistant({ reasoning_content: "rc" })],
  [assistant({ reasoning: "r", thinking: "t", thought: "th", reasoning_text: "rt" })],
  [assistant({ encrypted_content: "enc" })],
  [assistant({ signature: "sig", reasoning_content: "both" })],
  [assistant({ reasoning_details: [{ type: "reasoning.text", text: "detail" }] })],
  [assistant({ reasoning_details: [{ type: "reasoning.summary", summary: "s" }] })],
  [assistant({ reasoning_details: [{ type: "reasoning.encrypted", data: "blob" }] })],
  [assistant({ reasoning_details: [{ type: "reasoning.text", text: "t", signature: "s" }, { type: "reasoning.encrypted", data: "b" }, "raw"] })],
  [assistant({ reasoning_details: [{ type: "reasoning.text", content: "c" }], format: "f" })],
  [assistant({ reasoning_content: "   " }), { role: "user", content: "next" }],
  [assistant({ reasoning_details: [{ type: "reasoning.encrypted", data: "only" }] }), assistant({ reasoning_content: "later" })],
];
const chatBodies = chatMessages.map((messages) => ({ messages }));
chatBodies.push({ messages: "not an array" });
chatBodies.push({});

const apply = [];
for (const [format, bodies] of [["responses", responsesBodies], ["chat", chatBodies]]) {
  for (const body of bodies) {
    for (const transport of ["opaque", "plaintext"]) {
      for (const reject of [false, true]) {
        const provider = transport === "opaque" ? "codex" : "gemini";
        const out = structuredClone(body);
        const result = m.applyReasoningInputPolicy(out, format, {
          provider,
          onIncompatibleReasoning: reject ? "reject" : undefined,
        });
        apply.push({ format, transport, reject, body, out, incompatible: result.incompatibleReasoning });
      }
    }
  }
}
const providers = ["codex", " CX ", "openai", "xai-oauth", "xao", "gemini", "claude", "openai-compatible-responses-x", "custom-openai-responses", "my-codex-proxy", "some-responses", "", null];
const transport = [];
for (const provider of providers) {
  for (const preserve of [false, true]) {
    transport.push([provider, preserve, m.resolveReasoningTransport(provider, preserve)]);
  }
}
writeFileSync(process.argv[3], JSON.stringify({ apply, transport }));
console.log("ok", apply.length, transport.length);
