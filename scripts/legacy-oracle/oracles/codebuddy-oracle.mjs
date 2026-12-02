// Legacy CodeBuddy executors: the request shaping of
// CodeBuddyCnExecutor.transformRequest (open-sse/executors/codebuddy-cn.ts)
// and CodeBuddyIntlExecutor.transformRequest
// (open-sse/executors/codebuddy-intl.ts) after the DefaultExecutor pass.
//
// The method bodies are cut out of their sources (from the transformed-object
// check to `return out;`) and run with Node's type stripping on a copy of
// each input, standing in for the default executor's own result. argv[2] is
// the legacy open-sse directory, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.argv[2];
// A Windows checkout may carry CRLF line ends.
const read = (path) => readFileSync(join(root, path), "utf8").replaceAll("\r\n", "\n");

/** The body of `transformRequest` after the default executor call. */
function shapingBody(source, name) {
  const method = source.indexOf("  transformRequest(");
  if (method < 0) throw new Error(`${name}: transformRequest not found`);
  const marker = "const transformed = super.transformRequest(model, body, stream, credentials);";
  const start = source.indexOf(marker, method);
  const end = source.indexOf("    return out;\n  }", start);
  if (start < 0 || end < 0) throw new Error(`${name}: shaping body not found`);
  return source.slice(start + marker.length, end + "    return out;".length);
}

const dir = join(tmpdir(), "red-router-oracle", "codebuddy");
mkdirSync(dir, { recursive: true });
const moduleText = [
  "export function cn(transformed: unknown): unknown {",
  shapingBody(read("executors/codebuddy-cn.ts"), "codebuddy-cn"),
  "}",
  "export function intl(transformed: unknown): unknown {",
  shapingBody(read("executors/codebuddy-intl.ts"), "codebuddy-intl"),
  "}",
].join("\n");
writeFileSync(join(dir, "shaping.ts"), moduleText);
const shaping = await import(pathToFileURL(join(dir, "shaping.ts")).href);

const user = (content) => ({ role: "user", content });
const system = (content) => ({ role: "system", content });
const text = (value) => ({ type: "text", text: value });
const tool = (name, description) => ({
  type: "function",
  function: { name, description, parameters: { type: "object" } },
});

const inputs = [
  ["plain", { model: "glm-5.1", messages: [user("hi")] }],
  ["already streaming", { model: "glm-5.1", stream: true, messages: [user("hi")] }],
  ["stream false", { model: "glm-5.1", stream: false, messages: [user("hi")] }],
  ["effort none", { model: "m", reasoning_effort: "none", messages: [user("hi")] }],
  ["effort off", { model: "m", reasoning_effort: "off", messages: [user("hi")] }],
  ["effort high", { model: "m", reasoning_effort: "high", messages: [user("hi")] }],
  ["effort empty", { model: "m", reasoning_effort: "", messages: [user("hi")] }],
  ["effort zero", { model: "m", reasoning_effort: 0, messages: [user("hi")] }],
  ["effort true", { model: "m", reasoning_effort: true, messages: [user("hi")] }],
  ["effort null", { model: "m", reasoning_effort: null, messages: [user("hi")] }],
  ["claude code prompt", { model: "m", messages: [system("You are Claude Code, Anthropic's official CLI for Claude."), user("hi")] }],
  ["typed agent prompt", { model: "m", messages: [{ role: "system", content: [text("You are an AI coding agent."), { type: "image_url" }] }, user("hi")] }],
  ["identity markers", { model: "m", messages: [system("Rules\n<role>planner</role>"), system("cc_entrypoint = vscode"), system("Powered by OhMyOpenCode")] }],
  ["newline breaks a dot", { model: "m", messages: [system("Claude Code\nis the official CLI"), user("hi")] }],
  ["same line dot", { model: "m", messages: [system("claude-code, the official cli"), user("hi")] }],
  ["legit system", { model: "m", messages: [system("You are a translator."), user("hola")] }],
  ["long system", { model: "m", messages: [system("a".repeat(2001)), user("hi")] }],
  ["boundary system", { model: "m", messages: [system("a".repeat(2000)), user("hi")] }],
  ["utf16 boundary", { model: "m", messages: [system("\u{1F600}".repeat(1000)), system("\u{1F600}".repeat(1001))] }],
  ["empty and odd messages", { model: "m", messages: [null, 3, "text", [1], system(""), system([]), { role: "system" }, { role: "developer", content: "You are Claude Code" }, { role: "assistant", content: "ok" }, user([text("typed")])] }],
  ["top-level system string", { model: "m", system: "You are Claude Code", messages: [user("hi")] }],
  ["top-level system blocks", { model: "m", system: [text("you are cursor")], messages: [user("hi")] }],
  ["top-level system legit", { model: "m", system: "Answer briefly.", messages: [user("hi")] }],
  ["top-level system empty", { model: "m", system: "", messages: [user("hi")] }],
  ["small tools", { model: "m", messages: [user("hi")], tools: [tool("read", "Reads a file")] }],
  ["oversized tools", { model: "m", messages: [user("hi")], tools: [tool("read", "x".repeat(66_000)), tool("write", "Writes"), { type: "function", function: { name: "bare" } }, { type: "custom", function: { name: "c", description: "kept" } }, { type: "function", function: [1] }, 7] }],
  ["empty tools", { model: "m", messages: [user("hi")], tools: [] }],
  ["no messages", { model: "m" }],
  ["messages not an array", { model: "m", messages: "hi" }],
  ["array body", [1, 2]],
  ["string body", "hello"],
];

const cases = [];
for (const [edition, shape] of [["cn", shaping.cn], ["intl", shaping.intl]]) {
  for (const [name, body] of inputs) {
    // The international executor keeps tool descriptions: one oversized list is enough.
    if (edition === "intl" && name === "oversized tools") continue;
    const out = shape(structuredClone(body));
    cases.push({ edition, name, body, out });
  }
}
writeFileSync(process.argv[3], JSON.stringify({ cases }));
