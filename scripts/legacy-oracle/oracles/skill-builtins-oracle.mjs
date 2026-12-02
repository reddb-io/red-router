// Skill builtin handlers (src/lib/skills/builtins.ts), the container command
// lines (src/lib/skills/containerProvider.ts), the skill output projection
// (projectSkillOutputForBoundary and the failure detection of
// src/lib/skills/executor.ts) and the public-only URL guard
// (src/shared/network/outboundUrlGuard.ts and privateHost.ts), pinned for
// rust/red-routerd/src/skill_builtins.rs.
//
// builtins.ts, containerProvider.ts and executor.ts are transpiled from
// source with their imports replaced by stubs: the data directory is a
// scratch directory, the sandbox runner and the outbound fetch record what
// they were asked and answer the case's canned result. The sanitizers and the
// URL guard are the real modules. Absolute scratch paths are written as
// `<workspace>` with `/` separators.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { readFileSync } from "node:fs";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const nodeRequire = createRequire(import.meta.url);
const ts = require("typescript");
const root = process.argv[2];
const out = process.argv[3];

const sanitizers = await import(pathToFileURL(join(root, "open-sse/utils/errorSanitization.ts")).href);
const guard = await import(pathToFileURL(join(root, "src/shared/network/outboundUrlGuard.ts")).href);

// Small limits so the truncation cases stay readable; the Rust test uses the same.
process.env.SKILLS_MAX_FILE_BYTES = "64";
process.env.SKILLS_MAX_HTTP_RESPONSE_BYTES = "16";
process.env.SKILLS_MAX_SANDBOX_OUTPUT_CHARS = "10";
process.env.SKILLS_SANDBOX_TIMEOUT_MS = "";
process.env.SKILLS_SANDBOX_NETWORK_ENABLED = "";
process.env.SKILLS_ALLOWED_SANDBOX_IMAGES = "busybox:1.36, ";

const dataDir = mkdtempSync(join(tmpdir(), "skill-builtins-oracle-"));

const STUBS = `
const logger = () => ({ info() {}, debug() {}, warn() {}, error() {} });
const state = { sandboxCalls: [], sandboxResult: null, fetchCalls: [], fetchResponse: null, platform: "linux" };
const resolveDataDir = () => DATA_DIR;
const executeWebSearch = async () => { throw new Error("not used"); };
const executeWebFetch = async () => { throw new Error("not used"); };
const sandboxRunner = { run: async (image, command, env, config) => { state.sandboxCalls.push({ image, command, env, config }); return state.sandboxResult; } };
const safeOutboundFetch = async (url, options) => { state.fetchCalls.push({ url, options }); return state.fetchResponse; };
const fs = nodeRequire("fs/promises");
const path = nodeRequire("path");
const { createHash, randomUUID } = nodeRequire("crypto");
const os = { platform: () => state.platform };
const createRequire = () => () => ({ spawnSync: () => ({ status: 1, stdout: "" }) });
const sanitizeErrorMessage = SANITIZERS.sanitizeErrorMessage;
const sanitizeUpstreamDetails = SANITIZERS.sanitizeUpstreamDetails;
const skillRegistry = {};
const builtinSkills = {};
const getDbInstance = () => { throw new Error("not used"); };
const getSettings = async () => ({});
const SkillStatus = { SUCCESS: "success", ERROR: "error", RUNNING: "running" };
`;

function load(relative, extra = "") {
  let source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  source = source.replace(/^import[\s\S]*?;\n/gm, "").replace(/createRequire\(import\.meta\.url\)/g, 'createRequire("x")');
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  new Function("exports", "Buffer", "nodeRequire", "DATA_DIR", "SANITIZERS", `${STUBS}\n${js}\nexports.state = state;\n${extra}`)(
    exports,
    Buffer,
    nodeRequire,
    dataDir,
    sanitizers
  );
  return exports;
}

const builtins = load("src/lib/skills/builtins.ts");
const containers = load("src/lib/skills/containerProvider.ts", "exports.osState = state;");
const executor = load(
  "src/lib/skills/executor.ts",
  "exports.isSkillFailureOutput = isSkillFailureOutput; exports.skillFailureMessage = skillFailureMessage;"
);

const clean = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));
const scrub = (text) => text.split(dataDir).join("<workspace>").replace(/\\/g, "/");
const context = { apiKeyId: "key-a", sessionId: "session-1" };

async function call(handler, input) {
  try {
    return { ok: clean(await builtins.builtinSkills[handler](input, context)) };
  } catch (error) {
    return { error: scrub(error instanceof Error ? error.message : String(error)) };
  }
}

// File handlers, run in order against one workspace.
const fileCalls = [
  ["file_read", {}],
  ["file_read", { path: "" }],
  ["file_read", { path: 7 }],
  ["file_read", { path: "notes.txt", encoding: "latin1" }],
  ["file_read", { path: "notes.txt", encoding: null }],
  ["file_read", { path: "/etc/passwd" }],
  ["file_read", { path: "../escape.txt" }],
  ["file_read", { path: "a/../../escape.txt" }],
  ["file_read", { path: "." }],
  ["file_read", { path: "a/.." }],
  ["file_read", { path: "..hidden" }],
  ["file_read", { path: "sub/.ENV" }],
  ["file_read", { path: "x\\.git\\config" }],
  ["file_read", { path: "Secrets/key" }],
  ["file_read", { path: ".ssh" }],
  ["file_read", { path: "missing.txt" }],
  ["file_write", { path: "notes.txt" }],
  ["file_write", { content: "x" }],
  ["file_write", { path: "notes.txt", content: 5 }],
  ["file_write", { path: "notes.txt", content: "hello" }],
  ["file_read", { path: "notes.txt" }],
  ["file_read", { path: "./notes.txt", encoding: "base64" }],
  ["file_write", { path: "notes.txt", content: " world", append: true }],
  ["file_read", { path: "notes.txt" }],
  ["file_write", { path: "notes.txt", content: "again", overwrite: false }],
  ["file_write", { path: "fresh.txt", content: "new", overwrite: 0 }],
  ["file_write", { path: "notes.txt", content: "", append: "yes" }],
  ["file_write", { path: "notes.txt", content: "reset", overwrite: "" , append: 0 }],
  ["file_read", { path: "notes.txt" }],
  ["file_write", { path: "deep/dir/file.txt", content: "ünï" }],
  ["file_read", { path: "deep/dir/file.txt" }],
  ["file_read", { path: "deep\\dir\\file.txt" }],
  ["file_read", { path: "deep" }],
  ["file_write", { path: "big.txt", content: "x".repeat(65) }],
  ["file_write", { path: "edge.txt", content: "é".repeat(32) }],
  ["file_read", { path: "edge.txt" }],
  ["file_write", { path: "../out.txt", content: "x" }],
  ["file_write", { path: ".git/hooks", content: "x" }],
];
const files = [];
for (const [handler, input] of fileCalls) {
  files.push([handler, input, await call(handler, input)]);
}
// A file over the read limit, written behind the handlers' back.
const contextId = nodeRequire("crypto").createHash("sha256").update("key-a").digest("hex").slice(0, 24);
writeFileSync(join(dataDir, "skills", "workspaces", contextId, "huge.txt"), "y".repeat(65));
files.push(["file_read", { path: "huge.txt" }, await call("file_read", { path: "huge.txt" })]);

// Sandbox handlers: the runner records the call and answers a canned result.
const sandboxResult = { exitCode: 0, stdout: "out", stderr: "", duration: 12, killed: false };
const sandboxCases = [
  ["eval_code", {}, sandboxResult],
  ["eval_code", { code: "" }, sandboxResult],
  ["eval_code", { code: "1+1" }, sandboxResult],
  ["eval_code", { code: "print(1)", language: "Python" }, sandboxResult],
  ["eval_code", { code: "print(1)", language: "py" }, sandboxResult],
  ["eval_code", { code: "1", language: "JS", image: "  busybox:1.36  " }, sandboxResult],
  ["eval_code", { code: "1", language: "ruby" }, sandboxResult],
  ["eval_code", { code: "1", image: "ubuntu:latest" }, sandboxResult],
  ["eval_code", { code: "1", image: "   " }, sandboxResult],
  ["eval_code", { code: "1", image: 5 }, sandboxResult],
  ["eval_code", { code: "1", timeoutMs: 5000, networkEnabled: true }, sandboxResult],
  ["eval_code", { code: "1", timeoutMs: 999999 }, sandboxResult],
  ["eval_code", { code: "1", timeoutMs: 0 }, sandboxResult],
  ["eval_code", { code: "1", timeoutMs: -3 }, sandboxResult],
  ["eval_code", { code: "1", timeoutMs: 1.5 }, sandboxResult],
  ["eval_code", { code: "1", timeoutMs: "2500" }, sandboxResult],
  ["eval_code", { code: "1", timeoutMs: null }, sandboxResult],
  ["eval_code", { code: "1" }, { exitCode: 1, stdout: "0123456789abc", stderr: "boom", duration: 3, killed: false }],
  ["eval_code", { code: "1" }, { exitCode: null, stdout: "", stderr: "0123456789", duration: 10000, killed: true }],
  ["eval_code", { code: "1" }, { exitCode: -1, stdout: "", stderr: "spawn docker ENOENT", duration: 1, killed: false }],
  ["execute_command", {}, sandboxResult],
  ["execute_command", { command: "ls" }, sandboxResult],
  ["execute_command", { command: "echo", args: ["a", 1, 1.5, true, -0, 1e21] }, sandboxResult],
  ["execute_command", { command: "echo", args: "a b" }, sandboxResult],
  ["execute_command", { command: "echo", args: null }, sandboxResult],
  ["execute_command", { command: "echo", args: [{}] }, sandboxResult],
  ["execute_command", { command: "echo", args: [null] }, sandboxResult],
  ["execute_command", { command: "echo", image: "node:22-alpine", networkEnabled: "true" }, sandboxResult],
  ["execute_command", { command: "false" }, { exitCode: 2, stdout: "", stderr: "", duration: 4, killed: false }],
];
const sandbox = [];
for (const [handler, input, result] of sandboxCases) {
  builtins.state.sandboxCalls.length = 0;
  builtins.state.sandboxResult = result;
  const answer = await call(handler, input);
  sandbox.push([handler, input, result, clean(builtins.state.sandboxCalls[0] ?? null), answer]);
}

// http_request: the fetch records its options and answers a canned response.
const okResponse = { status: 200, statusText: "OK", headers: { "content-type": "text/plain" }, body: "hello" };
const httpCases = [
  [{}, okResponse],
  [{ url: "" }, okResponse],
  [{ url: "https://example.com/a" }, okResponse],
  [{ url: "https://example.com/a", method: "post", body: { a: 1 } }, okResponse],
  [{ url: "https://example.com/a", method: "PUT", headers: { "X-Test": "1" }, body: { a: 1 } }, okResponse],
  [{ url: "https://example.com/a", method: "PATCH", headers: { "content-type": "text/csv" }, body: [1, 2] }, okResponse],
  [{ url: "https://example.com/a", method: "POST", body: "raw text" }, okResponse],
  [{ url: "https://example.com/a", method: "POST", body: 42 }, okResponse],
  [{ url: "https://example.com/a", method: "DELETE", body: null }, okResponse],
  [{ url: "https://example.com/a", method: "GET", body: "dropped" }, okResponse],
  [{ url: "https://example.com/a", method: "TRACE" }, okResponse],
  [{ url: "https://example.com/a", method: 5 }, okResponse],
  [
    {
      url: "https://example.com/a",
      headers: { Host: "evil", Authorization: "x", " Cookie ": "c", "x-num": 3, "x-bool": false, "x-obj": {}, "": "e", "Proxy-Authorization": "p", "X-Keep": "k" },
    },
    okResponse,
  ],
  [{ url: "https://example.com/a", headers: ["a"] }, okResponse],
  [{ url: "https://example.com/a", headers: { cookie: "only" } }, okResponse],
  [{ url: "https://example.com/a", timeoutMs: 70000 }, okResponse],
  [{ url: "https://example.com/a", timeoutMs: 0 }, okResponse],
  [{ url: "https://example.com/a", maxBytes: 4 }, { ...okResponse, body: "hello world" }],
  [{ url: "https://example.com/a", maxBytes: 100 }, { ...okResponse, body: "0123456789abcdefghij" }],
  [{ url: "https://example.com/a", maxBytes: "x" }, { ...okResponse, body: "0123456789abcdefghij" }],
  [{ url: "https://example.com/a" }, { ...okResponse, body: "éééééééééé" }],
  [{ url: "https://example.com/a", method: "HEAD" }, okResponse],
  [{ url: "https://example.com/a" }, { status: 404, statusText: "Not Found", headers: { "x-a": "1", "X-B": "2" }, body: "missing" }],
];
const http = [];
for (const [input, response] of httpCases) {
  builtins.state.fetchCalls.length = 0;
  builtins.state.fetchResponse = new Response(input.method === "HEAD" ? null : response.body, {
    status: response.status,
    statusText: response.statusText,
    headers: response.headers,
  });
  const answer = await call("http_request", input);
  const recorded = builtins.state.fetchCalls[0] ?? null;
  http.push([input, response, clean(recorded), answer]);
}

// The public-only guard on the URL and on each address a name resolves to.
const urls = [
  "https://example.com/x",
  "http://example.com:8080/x?y=1",
  "ftp://example.com/x",
  "not a url",
  "https://user:pass@example.com/",
  "https://user@example.com/",
  "http://localhost/",
  "http://LOCALHOST./",
  "http://api.localhost/",
  "http://printer.local/",
  "http://metadata.google.internal/",
  "http://127.0.0.1/",
  "http://127.1.2.3/",
  "http://2130706433/",
  "http://0.0.0.0/",
  "http://10.1.2.3/",
  "http://172.16.0.1/",
  "http://172.32.0.1/",
  "http://192.168.1.1/",
  "http://169.254.169.254/",
  "http://100.64.0.1/",
  "http://100.128.0.1/",
  "http://192.0.0.8/",
  "http://224.0.0.1/",
  "http://240.0.0.1/",
  "http://168.63.129.16/",
  "http://8.8.8.8/",
  "http://[::1]/",
  "http://[::]/",
  "http://[::ffff:127.0.0.1]/",
  "http://[::ffff:8.8.8.8]/",
  "http://[fc00::1]/",
  "http://[fe80::1]/",
  "http://[fec0::1]/",
  "http://[ff02::1]/",
  "http://[64:ff9b::a00:1]/",
  "http://[2002:a00:1::]/",
  "http://[2001:4860:4860::8888]/",
];
const urlGuard = urls.map((url) => {
  try {
    guard.parseAndValidatePublicUrl(url);
    return [url, null];
  } catch (error) {
    return [url, error.message];
  }
});

// Container command lines and the platform priority.
const configs = [
  { cpuLimit: 100, memoryLimit: 256, timeout: 10000, networkEnabled: false, readOnly: true },
  { cpuLimit: 150, memoryLimit: 512, timeout: 10000, networkEnabled: true, readOnly: false },
];
const commands = [];
for (const provider of containers.ALL_PROVIDERS) {
  for (const config of configs) {
    const built = provider.buildRun("node:22-alpine", ["node", "--eval", "1"], "sbx-1", config);
    const kill = containers.buildKillCommand(provider, "sbx-1");
    commands.push([provider.id, config, built.command, built.args, kill.command, kill.args]);
  }
}
const priority = ["darwin", "win32", "linux", "freebsd"].map((platform) => {
  containers.osState.platform = platform;
  return [platform, containers.platformPriority()];
});

// Skill output projection and failure detection.
const outputs = [
  { success: true, value: 1 },
  { success: false, error: "bad" },
  { status: 404, statusText: "Not Found" },
  { status: 399 },
  { status: "Failed " },
  { type: "error", message: "m" },
  { event: "FAILURE", reason: "r" },
  { kind: "failed" },
  { status: 500, message: 7, reason: "why" },
  { success: false },
  { ok: true, nested: { error: "inner", note: "inner" }, list: ["inner", "other"] },
  { ok: true, warnings: [{ detail: "w" }], text: "w" },
  { ok: true, Error_: "e" },
  { ok: true, "warn-ings": "z" },
];
const projection = outputs.map((output) => [
  output,
  executor.isSkillFailureOutput(output),
  executor.skillFailureMessage(output),
  clean(executor.projectSkillOutputForBoundary(output)),
]);

rmSync(dataDir, { recursive: true, force: true });
writeFileSync(out, JSON.stringify({ files, sandbox, http, urlGuard, commands, priority, projection }));
console.log(`files ${files.length}, sandbox ${sandbox.length}, http ${http.length}, urls ${urlGuard.length}`);
