// Legacy Kimi Coding executor pieces: KimiExecutor.transformRequest after the
// default executor's cleanup (open-sse/executors/kimi.ts with
// kimiToolNames.ts and flattenOpenAIToolRootAnyOf), the Kimi Code identity
// headers and static thinking policy (config/providers/registry/kimi/coding/
// runtime.ts and buildKimiThinkingMetadata of
// handlers/chatCore/executionCredentials.ts), the refresh device id and form
// of services/tokenRefresh/providers/kimiCoding.ts and the translator's
// applyKimiCodingThinking (translator/helpers/claudeHelper.ts).
//
// The functions are cut out of their sources and run with Node's type
// stripping; the executor's protocol and thinking policy are passed as the
// per-request credential metadata chatCore sets. argv[2] is the legacy
// open-sse directory, argv[3] the output file.
import { pbkdf2Sync } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

delete process.env.KIMI_CLI_VERSION;
const root = process.argv[2];
const read = (path) => readFileSync(join(root, path), "utf8");

/** The text of a top-level function: its declaration to the first closing
 * brace at the start of a line (the formatter's top-level end). */
function cut(source, name) {
  const start = source.search(new RegExp(`(export )?function ${name}\\(`));
  if (start < 0) throw new Error(`function ${name} not found`);
  const end = source.indexOf("\n}", start);
  if (end < 0) throw new Error(`function ${name} has no end`);
  return source.slice(start, end + 2).replace(/^export /, "");
}

const dir = join(tmpdir(), "red-router-oracle", "kimi-coding");
mkdirSync(dir, { recursive: true });
const write = (name, text) => {
  writeFileSync(join(dir, name), text);
  return pathToFileURL(join(dir, name)).href;
};

const runtimeUrl = write("runtime.ts", read("config/providers/registry/kimi/coding/runtime.ts"));
const toolNamesUrl = write("kimiToolNames.ts", read("executors/kimiToolNames.ts"));
const sanitizerUrl = write("toolSchemaSanitizer.ts", read("services/toolSchemaSanitizer.ts"));

// ── KimiExecutor.transformRequest ──
const kimi = read("executors/kimi.ts");
const bodyStart = kimi.indexOf("type JsonRecord");
const bodyEnd = kimi.indexOf("export class KimiExecutor");
const tailStart = kimi.indexOf("    const withNames = ensureToolMessageNames(record);");
const tailEnd = kimi.indexOf("return stream ? { ...normalized, stream: true } : normalized;");
if ([bodyStart, bodyEnd, tailStart, tailEnd].some((index) => index < 0)) {
  throw new Error("kimi.ts layout changed");
}
const executorUrl = write(
  "kimiExecutor.ts",
  [
    `import { ensureToolMessageNames } from "${toolNamesUrl}";`,
    `import { flattenOpenAIToolRootAnyOf } from "${sanitizerUrl}";`,
    `const FORMATS = { OPENAI: "openai", CLAUDE: "claude" };`,
    `type ProviderCredentials = any;`,
    kimi.slice(bodyStart, bodyEnd),
    "export function transform(record: JsonRecord, stream: boolean, credentials: ProviderCredentials): unknown {",
    kimi.slice(tailStart, tailEnd),
    "return stream ? { ...normalized, stream: true } : normalized;",
    "}",
  ].join("\n")
);
const { transform } = await import(executorUrl);

// ── The static thinking policy as chatCore passes it ──
const credentialsSource = read("handlers/chatCore/executionCredentials.ts");
const policyUrl = write(
  "kimiPolicy.ts",
  [
    `import { getKimiCodeStaticThinkingPolicy } from "${runtimeUrl}";`,
    cut(credentialsSource, "buildKimiThinkingMetadata"),
    cut(credentialsSource, "resolveKimiThinkingPolicyValues"),
    "export function staticPolicy(model: string) { return buildKimiThinkingMetadata({ model }, getKimiCodeStaticThinkingPolicy(model)); }",
  ].join("\n")
);
const { staticPolicy } = await import(policyUrl);

// ── applyKimiCodingThinking ──
const helper = read("translator/helpers/claudeHelper.ts");
const { applyKimiCodingThinking } = await import(
  write("kimiThinking.ts", `type KimiThinkingInput = any;\nexport ${cut(helper, "applyKimiCodingThinking")}`)
);

const runtime = await import(runtimeUrl);

// ── Request transforms ──
const k3 = staticPolicy("k3");
const policies = [
  {},
  k3,
  { supportsThinking: false },
  { supportsThinking: true, alwaysThinking: true, supportedThinkingEfforts: ["low", "high"], defaultThinkingEffort: "high" },
  { supportsThinking: true, supportedThinkingEfforts: ["low"], defaultThinkingEffort: "max" },
  { alwaysThinking: true },
];
const user = { role: "user", content: "hi" };
const toolHistory = [
  user,
  { role: "assistant", content: null, tool_calls: [{ id: "call_1", type: "function", function: { name: "lookup", arguments: "{}" } }, { id: 7, type: "function", function: { name: "numeric", arguments: "{}" } }, { type: "function", function: { name: "no_id" } }] },
  { role: "tool", tool_call_id: "call_1", content: "a" },
  { role: "tool", tool_call_id: 7, content: "b" },
  { role: "tool", tool_call_id: "call_1", name: "kept", content: "c" },
  { role: "tool", tool_call_id: "unknown", content: "d" },
  { role: "tool", content: "e" },
  { role: "assistant", content: "x", tool_calls: [{ id: "call_2", type: "function", function: { name: "lookup", arguments: "{}" } }], reasoning_content: "kept" },
  { role: "assistant", content: "y", tool_calls: [] },
];
const openaiBodies = [
  { model: "k3", messages: [user] },
  { model: "k3", messages: [user], max_tokens: 100 },
  { model: "k3", messages: [user], max_tokens: 100, max_completion_tokens: 50 },
  { model: "k3", messages: [user], max_tokens: null },
  { model: "k3", messages: [user], reasoning_effort: "high" },
  { model: "k3", messages: [user], reasoning_effort: "none" },
  { model: "k3", messages: [user], reasoning_effort: "auto" },
  { model: "k3", messages: [user], reasoning_effort: "  MEDIUM " },
  { model: "k3", messages: [user], reasoning_effort: "", reasoning: { effort: "low" } },
  { model: "k3", messages: [user], thinking: { type: "adaptive" } },
  { model: "k3", messages: [user], thinking: { type: "enabled", effort: "low", keep: 3 } },
  { model: "k3", messages: [user], thinking: { type: "disabled", keep: null } },
  { model: "k3", messages: [user], thinking: { type: "weird", keep: "last" } },
  { model: "k3", messages: [user], thinking: { type: "" } },
  { model: "k3", messages: [user], thinking: { keep: null }, reasoning_effort: "max" },
  { model: "k3", messages: [user], tools: [{ type: "function", function: { name: "f", parameters: { type: "object", anyOf: [{ required: ["a"] }] } } }, { name: "root", parameters: { anyOf: [] } }, "raw", { type: "function", function: { name: "g", parameters: { type: "object" } } }] },
  { model: "k3", messages: [user], stream_options: { include_usage: false, extra: 1 } },
  { model: "k3", messages: toolHistory },
  { model: "k3", messages: toolHistory, thinking: { type: "disabled" } },
];
const claudeUser = { role: "user", content: [{ type: "text", text: "hi" }] };
const claudeHistory = [
  claudeUser,
  { role: "assistant", content: [{ type: "text", text: "a" }, { type: "tool_use", id: "t1", name: "f", input: {} }] },
  { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: "r" }] },
  { role: "assistant", content: [{ type: "redacted_thinking", data: "x" }, { type: "tool_use", id: "t2", name: "f", input: {} }] },
  { role: "assistant", content: "plain" },
  { role: "assistant", content: [{ type: "text", text: "no tools" }] },
];
const claudeBodies = [
  { model: "k3", max_tokens: 10, messages: [claudeUser] },
  { model: "k3", max_tokens: 10, messages: [claudeUser], system: "s", thinking: { type: "enabled", budget_tokens: 500 } },
  { model: "k3", max_tokens: 10, messages: [claudeUser], thinking: { type: "enabled", budget_tokens: 5000 } },
  { model: "k3", max_tokens: 10, messages: [claudeUser], thinking: { type: "enabled", budget_tokens: 50000 } },
  { model: "k3", max_tokens: 10, messages: [claudeUser], thinking: { type: "disabled" }, context_management: { edits: [{ type: "clear_thinking_20251015", keep: "all" }, { type: "clear_tool_uses_20250919" }] }, betas: ["context-management-2025-06-27", "other"] },
  { model: "k3", max_tokens: 10, messages: [claudeUser], thinking: { type: "disabled" }, context_management: { edits: [{ type: "clear_thinking_20251015" }], other: 1 }, betas: ["context-management-2025-06-27"] },
  { model: "k3", max_tokens: 10, messages: [claudeUser], thinking: { type: "disabled" }, context_management: { edits: [{ type: "clear_thinking_20251015" }] }, betas: "not-an-array" },
  { model: "k3", max_tokens: 10, messages: claudeHistory, thinking: { type: "adaptive" } },
  { model: "k3", max_tokens: 10, messages: claudeHistory, output_config: { effort: "high", format: { type: "json" } } },
  { model: "k3", max_tokens: 10, messages: claudeHistory, reasoning_effort: "low", reasoning: { effort: "high" }, context_management: { edits: [{ type: "clear_tool_uses_20250919" }, { type: "clear_thinking_20251015", keep: { type: "thinking_turns", value: 1 } }] }, betas: ["other", "context-management-2025-06-27"] },
  { model: "k3", max_tokens: 10, messages: [claudeUser], thinking: { type: "weird" }, output_config: { format: {} } },
  { model: "k3", max_tokens: 10, messages: [claudeUser], thinking: { type: "enabled", effort: "none" } },
  { model: "k3", max_tokens: 10, messages: claudeHistory },
];
const transforms = [];
for (const [protocol, bodies] of [["openai", openaiBodies], ["claude", claudeBodies]]) {
  for (const body of bodies) {
    for (const policy of policies) {
      for (const stream of [false, true]) {
        const credentials = { providerSpecificData: { _omnirouteKimiTargetFormat: protocol, _omnirouteKimiThinking: structuredClone(policy) } };
        const expected = transform(structuredClone(body), stream, credentials);
        transforms.push({ protocol, stream, policy, body, expected });
      }
    }
  }
}

// ── applyKimiCodingThinking ──
const translatedThinking = [
  [{}, {}],
  [{ reasoning_effort: "HIGH" }, { model: "k3" }],
  [{ reasoning_effort: "none" }, {}],
  [{ reasoning_effort: "auto" }, {}],
  [{ reasoning_effort: "", thinking: { type: "enabled" } }, { output_config: { format: 1 } }],
  [{ thinking: { type: "disabled", effort: "high" } }, {}],
  [{ thinking: { type: "enabled", effort: "Low" } }, { output_config: { format: 1 } }],
  [{ thinking: { type: "enabled" } }, {}],
  [{ reasoning_effort: null, thinking: { effort: null } }, {}],
  [{ reasoning_effort: 5 }, {}],
].map(([body, result]) => {
  const expected = structuredClone(result);
  applyKimiCodingThinking(expected, structuredClone(body));
  return { body, result, expected };
});

// ── Identity headers ──
const identities = [
  {},
  { deviceId: "0123456789abcdef0123456789ABCDEF" },
  { deviceId: "2f0c1b9e-1c4b-4a8e-9b51-1f7a1a2b3c4d", deviceName: "Ada’s Mac", deviceModel: "macOS 15.1 arm64", osVersion: "24.1.0" },
  { deviceId: "  ", deviceName: "éé", deviceModel: "  ", osVersion: " 10.0.22621 " },
  { deviceId: "short id\n", deviceName: "host\tname", deviceModel: "Linux 6.8 x64" },
].map((identity) => ({
  identity,
  headers: runtime.buildKimiCodeIdentityHeaders(identity),
  userAgent: runtime.getKimiCodeCliUserAgent(),
}));
const deviceIds = ["", "  ", "abc", "0123456789abcdef0123456789abcdef", "0123456789ABCDEF0123456789abcdeg", "é0123456789abcdef0123456789abcdef", "00000000-0000-0000-0000-000000000000"].map(
  (value) => [value, runtime.normalizeKimiDeviceId(value)]
);
const sanitized = ["", "   ", "plain", " ok ", "ünïcode", "日本", "a\u0000b", "tab\there"].map((value) => [value, runtime.sanitizeKimiHeaderValue(value)]);
const policiesByModel = ["k3", "K3", "kimi-coding/k3", "k3-preview", "k30", "kimi-for-coding", "kimi-for-coding-highspeed", " k3 "].map((model) => [model, staticPolicy(model)]);

// ── Refresh ──
// The expressions of refreshKimiCodingToken for the device id and model.
const refreshDeviceIds = [
  [{}, "refresh-token-1"],
  [{}, "eyJhbGciOiJIUzI1NiJ9." + "a".repeat(120) + ".signature"],
  [{ deviceId: "0123456789abcdef0123456789abcdef" }, "ignored"],
  [{ deviceId: "  ", deviceModel: "  Linux 6.8 x64 " }, "refresh-token-2"],
].map(([identity, refreshToken]) => {
  const deviceId =
    runtime.normalizeKimiDeviceId(identity?.deviceId) ||
    runtime.normalizeKimiDeviceId(pbkdf2Sync(refreshToken, "kimi-device-id", 1000, 16, "sha256").toString("hex"));
  const persistedModel = typeof identity?.deviceModel === "string" ? identity.deviceModel.trim() : "";
  const headers = runtime.buildKimiCodeIdentityHeaders({ deviceId, deviceModel: persistedModel || undefined });
  return { identity, refreshToken, deviceId: headers["X-Msh-Device-Id"], deviceModel: persistedModel ? headers["X-Msh-Device-Model"] : null };
});
const refreshForm = new URLSearchParams({ grant_type: "refresh_token", refresh_token: "r+1", client_id: "client" }).toString();

writeFileSync(
  process.argv[3],
  JSON.stringify({ transforms, translatedThinking, identities, deviceIds, sanitized, policies: policiesByModel, refreshDeviceIds, refreshForm })
);
console.log("ok", transforms.length, translatedThinking.length, identities.length);
