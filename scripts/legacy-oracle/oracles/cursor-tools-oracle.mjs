// Legacy Cursor client tools: the OpenAI tool -> McpToolDefinition mapping and
// google.protobuf.Value encoder (open-sse/utils/cursorAgentProtobuf.ts), the
// run request, request context and MCP state answers that carry the tools, the
// tool-commit directive and tool_choice line (executors/cursor.ts and
// executors/cursor/prompt.ts), the built-in tool bridge
// (executors/cursor/builtinToolBridge.ts), the client platform inference
// (inferCursorClientPlatform in executors/cursor.ts) and the frames that answer
// a held exec with the client's result (utils/cursorAgentProtobuf/execResults.ts
// and pi.ts, as services/cursorSessionManager.ts picks them).
//
// The modules are copied with their relative layout and run with Node's type
// stripping; the executor's helpers are cut out by name. argv[2] is the legacy
// open-sse directory, argv[3] the output file.
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.argv[2];
const read = (path) => readFileSync(join(root, path), "utf8");

function cut(source, name) {
  const start = source.search(new RegExp(`(export )?function ${name}\\(`));
  if (start < 0) throw new Error(`function ${name} not found`);
  const end = source.indexOf("\n}", start);
  if (end < 0) throw new Error(`function ${name} has no end`);
  return source.slice(start, end + 2).replace(/^export /, "");
}

function cutConst(source, name) {
  const start = source.indexOf(`const ${name} = `);
  if (start < 0) throw new Error(`const ${name} not found`);
  const end = source.indexOf(";", source.indexOf("].join(", start));
  return source.slice(start, end + 1);
}

const dir = join(tmpdir(), "red-router-oracle", "cursor-tools");
const copy = (path, text = read(path)) => {
  mkdirSync(dirname(join(dir, path)), { recursive: true });
  writeFileSync(join(dir, path), text);
  return pathToFileURL(join(dir, path)).href;
};
copy("utils/kimiToolCallNarration.ts");
for (const name of readdirSync(join(root, "utils/cursorAgentProtobuf"))) {
  copy(`utils/cursorAgentProtobuf/${name}`);
}
const protoUrl = copy("utils/cursorAgentProtobuf.ts");
const wireUrl = pathToFileURL(join(dir, "utils/cursorAgentProtobuf/wire.ts")).href;
const resultsUrl = pathToFileURL(join(dir, "utils/cursorAgentProtobuf/execResults.ts")).href;
const piUrl = pathToFileURL(join(dir, "utils/cursorAgentProtobuf/pi.ts")).href;
const promptUrl = copy("executors/cursor/prompt.ts");
const bridgeUrl = copy("executors/cursor/builtinToolBridge.ts");
const cursor = read("executors/cursor.ts");
const helpersUrl = copy(
  "executors/cursorToolHelpers.ts",
  [
    `import { flattenMessages } from "../utils/cursorAgentProtobuf.ts";`,
    cutConst(cursor, "TOOL_COMMIT_DIRECTIVE"),
    "export { TOOL_COMMIT_DIRECTIVE };",
    cut(cursor, "inferCursorClientPlatform"),
    "export { inferCursorClientPlatform };",
  ].join("\n")
);

const proto = await import(protoUrl);
const wire = await import(wireUrl);
const results = await import(resultsUrl);
const pi = await import(piUrl);
const { toolChoiceDirectiveLine } = await import(promptUrl);
const bridge = await import(bridgeUrl);
const { TOOL_COMMIT_DIRECTIVE, inferCursorClientPlatform } = await import(helpersUrl);

const hex = (buffer) => Buffer.from(buffer).toString("hex");
const { encodeMessage, encodeString, encodeUInt32Field, encodeBoolField, encodeBytes } = wire;

// ── google.protobuf.Value ──
const values = [
  null, true, false, 0, 1, -3, 2.5, 1e21, -0.125, 4294967296, "", "text é \u{1F600}",
  [], [1, "a", null, [true]], {}, { b: 1, a: "x" }, { "2": "two", b: { c: [] }, "1": 1, "01": 0, "-1": -1 },
  { type: "object", properties: { city: { type: "string" } }, required: ["city"] },
].map((value) => ({ value, encoded: hex(proto.jsonSchemaToProtobufValue(value)) }));

// ── Tool sets ──
const str = (extra = {}) => ({ type: "string", ...extra });
const fn = (name, properties, required, extra = {}) => ({
  type: "function",
  function: { name, description: `${name} tool`, parameters: { type: "object", properties, ...(required ? { required } : {}), ...extra } },
});
const toolSets = {
  weather: [
    fn("get_weather", { city: str(), days: { type: "integer", minimum: 1 } }, ["city"]),
    { type: "function", name: " lookup ", description: "flat", parameters: { type: "object", properties: { q: str() } } },
    { type: "function", function: { name: "bare" } },
    { type: "function", function: { name: "  " } },
    { type: "function", name: "flat_only" },
  ],
  opencode: [
    fn("bash", { command: str({ description: "cmd" }), timeout: { type: "number" }, workdir: str(), description: str() }, ["command", "description"]),
    fn("read", { filePath: str(), offset: { type: "number" }, limit: { type: "number" } }, ["filePath"]),
    fn("write", { content: str(), filePath: str() }, ["content", "filePath"]),
    fn("edit", { filePath: str(), oldString: str(), newString: str(), replaceAll: { type: "boolean" } }, ["filePath", "oldString", "newString"]),
    fn("grep", { pattern: str(), path: str(), include: str() }, ["pattern"]),
    fn("glob", { pattern: str(), path: str() }, ["pattern"]),
    fn("list", { path: str(), ignore: { type: "array", items: str() } }),
    fn("webfetch", { url: str(), format: str({ enum: ["text", "markdown"] }), timeout: { type: "number" } }, ["url", "format"]),
    fn("pty_spawn", { command: str(), args: { type: "array", items: str() }, description: str(), cwd: str(), notifyOnExit: { type: "boolean" } }, ["command", "args", "description"]),
  ],
  claude: [
    fn("Bash", { command: str(), timeout: { type: "number", maximum: 600000 }, description: str() }, ["command"], { additionalProperties: false, $schema: "http://json-schema.org/draft-07/schema#" }),
    fn("Read", { file_path: str(), offset: { type: "integer", minimum: 0 }, limit: { type: "integer", exclusiveMinimum: 0 } }, ["file_path"]),
    fn("Write", { file_path: str(), content: str() }, ["file_path", "content"]),
    fn("Grep", { pattern: str(), path: str(), glob: str(), output_mode: str({ enum: ["content"] }) }, ["pattern"]),
    fn("Glob", { pattern: str(), path: str() }, ["pattern"]),
    fn("WebFetch", { url: str({ format: "uri" }), prompt: str() }, ["url", "prompt"]),
    fn("web_fetch", { link: str() }, ["link"]),
  ],
  odd: [
    fn("bash", { cmd: str({ pattern: "x" }) }),
    fn("shell", { cmd: str(), other: str() }, ["cmd", "other"]),
    fn("run_terminal_cmd", { cmd: str(), cwd: str(), timeout: { type: "integer" } }, ["cmd"]),
    { type: "function", function: { name: "read_file", parameters: { type: "object", properties: { path: str() }, if: {} } } },
    fn("read_file", { path: str(), offset: { type: "integer", maximum: 5 } }, ["path"]),
    fn("ls", { dir: str(), glob: str() }),
    fn("search", { query: str(), directory: str(), filePattern: str() }, ["query"]),
    fn("create_file", { path: str(), text: str() }, ["path"], { additionalProperties: true }),
    fn("fetch", { uri: str() }),
    fn("pty_spawn", { command: str(), args: { type: "array", items: { type: "number" } }, description: str() }),
  ],
};
const defs = Object.fromEntries(
  Object.entries(toolSets).map(([name, tools]) => [name, proto.openAIToolsToMcpDefs(tools)])
);
const ids = { conversationId: "11111111-2222-4333-8444-555555555555", messageId: "66666666-7777-4888-9999-000000000000" };
const tools = Object.entries(toolSets).map(([name, set]) => ({
  name,
  tools: set,
  defs: defs[name].map((def) => ({ name: def.name, description: def.description, schema: hex(def.inputSchemaBytes) })),
  request: hex(proto.buildAgentRequestBody({ modelId: "composer-2.5", userText: "go", tools: set, ...ids })),
  requestContext: hex(proto.encodeRequestContextResponse(4, "", defs[name])),
  mcpState: hex(proto.encodeMcpStateResponse(5, "", "omniroute", defs[name])),
}));

// ── tool_choice ──
const choices = [
  undefined, null, "auto", "none", "required", "bogus", { type: "function", function: { name: "get_weather" } },
  { type: "function", function: { name: "" } }, { type: "function" }, { function: { name: "x" } }, { type: "function", function: { name: "missing" } }, [],
];
const toolChoice = choices.map((choice) => ({
  choice: choice === undefined ? "__undefined__" : choice,
  directive: toolChoiceDirectiveLine(choice),
  selected: bridge.selectCursorBridgeTools(defs.weather, choice)?.map((tool) => tool.name) ?? null,
}));

// ── Client platform ──
const platformMessages = [
  [],
  [{ role: "user", content: "Platform: win32" }],
  [{ role: "system", content: "Platform: win32" }],
  [{ role: "system", content: "os=linux" }],
  [{ role: "system", content: "platform: darwin\nOS: Windows" }],
  [{ role: "system", content: "Operating   System = 'macOS'" }, { role: "system", content: "client platform: posix" }],
  [{ role: "system", content: [{ type: "text", text: "OS:\"windows\"" }] }],
  [{ role: "system", content: "myplatform: win32" }],
  [{ role: "system", content: "Platform: win32x" }],
];
const platforms = platformMessages.map((messages) => ({ messages, platform: inferCursorClientPlatform(messages) ?? null }));

// ── Built-in tool bridge ──
const execServer = (variantField, variant, { id = 7, execId = "exec-9" } = {}) =>
  hex(
    encodeMessage(2, [
      encodeUInt32Field(1, id),
      ...(execId ? [encodeString(15, execId)] : []),
      encodeMessage(variantField, variant),
    ])
  );
const shellArgs = (command, extra = []) => [encodeString(1, command), encodeString(2, "/work"), ...extra];
const execPayloads = [
  execServer(7, [encodeString(1, "src/a.ts")]),
  execServer(7, [encodeString(1, "src/a.ts"), encodeUInt32Field(4, 10), encodeUInt32Field(5, 20)]),
  execServer(7, [encodeString(1, "src/a.ts"), encodeUInt32Field(4, 4294967295)]),
  execServer(7, [encodeString(1, "src/a.ts"), encodeUInt32Field(5, 0)]),
  execServer(7, [encodeString(1, "")]),
  execServer(3, [encodeString(1, "b.txt"), encodeString(2, "line1\nline2")]),
  execServer(3, [encodeString(1, "b.txt"), encodeString(2, "x"), encodeBytes(5, Buffer.from("raw"))]),
  execServer(3, [encodeString(1, "b.txt"), encodeString(2, "x"), encodeString(6, "latin1")]),
  execServer(3, [encodeString(1, "b.txt"), encodeString(2, "x"), encodeString(6, "UTF-8"), encodeUInt32Field(4, 1)]),
  execServer(3, [encodeString(1, " "), encodeString(2, "x")]),
  execServer(5, [encodeString(1, "TODO"), encodeString(2, "src"), encodeString(3, "*.ts"), encodeString(4, "content")]),
  execServer(5, [encodeString(1, "TODO"), encodeString(4, "files_with_matches")]),
  execServer(5, [encodeString(1, "TODO"), encodeString(4, "weird")]),
  execServer(5, [encodeString(1, " "), encodeString(2, "src"), encodeString(3, "**/*")]),
  execServer(5, [encodeString(1, ""), encodeString(3, " ")]),
  execServer(8, [encodeString(1, "dir")]),
  execServer(8, [encodeString(1, "  ")]),
  execServer(20, [encodeString(1, "https://example.com")]),
  execServer(20, [encodeString(1, " ")]),
  execServer(2, shellArgs("ls -la", [encodeUInt32Field(3, 30000), encodeUInt32Field(14, 86400000)])),
  execServer(2, shellArgs("sleep 1", [encodeBoolField(11, true)])),
  execServer(2, shellArgs("  ")),
  execServer(14, shellArgs("npm test")),
  execServer(52, shellArgs("pwd")),
  execServer(16, shellArgs("serve")),
  execServer(4, [encodeString(1, "gone.txt")]),
  execServer(45, [encodeString(1, "p.ts"), encodeUInt32Field(2, 5)]),
  execServer(45, [encodeString(1, "p.ts"), encodeUInt32Field(2, 5), encodeUInt32Field(3, 9)]),
  execServer(45, [encodeString(1, " ")]),
  execServer(46, [encodeString(1, "echo hi")]),
  execServer(46, [encodeString(1, "echo hi"), encodeUInt32Field(2, 10)]),
  execServer(47, [encodeString(1, "e.ts"), encodeMessage(2, [encodeString(1, "old"), encodeString(2, "new")])]),
  execServer(47, [encodeString(1, "e.ts"), encodeMessage(2, [encodeString(1, ""), encodeString(2, "new")])]),
  execServer(47, [encodeString(1, "e.ts"), encodeMessage(2, [encodeString(1, "a")]), encodeMessage(2, [encodeString(1, "b")])]),
  execServer(48, [encodeString(1, "w.ts"), encodeString(2, "content")]),
  execServer(49, [encodeString(1, "needle"), encodeString(2, "src")]),
  execServer(49, [encodeString(1, "needle"), encodeString(3, "*.rs")]),
  execServer(49, [encodeString(1, "needle"), encodeUInt32Field(4, 1)]),
  execServer(50, [encodeString(1, "*.ts"), encodeString(2, "src")]),
  execServer(50, [encodeString(1, "*.ts"), encodeUInt32Field(3, 3)]),
  execServer(51, [encodeString(1, "")]),
  execServer(51, [encodeString(1, "src"), encodeUInt32Field(2, 2)]),
];
const bridges = [];
for (const payload of execPayloads) {
  const event = proto.decodeExecServerEvent(Buffer.from(payload, "hex"));
  for (const set of Object.keys(defs)) {
    for (const platform of [undefined, "windows", "posix"]) {
      const bridged = pi.isPiExecEvent(event)
        ? bridge.bridgeCursorPiTool(event, defs[set])
        : bridge.bridgeCursorBuiltinTool(event, defs[set], platform);
      bridges.push({ payload, kind: event.kind, set, platform: platform ?? null, bridge: bridged ?? null });
    }
  }
}

// ── Held exec answers ──
const held = [];
const push = (name, args, frame) => held.push({ name, args, frame: hex(frame) });
for (const content of ["", "a\nb\n", "é"]) push("read", ["p", content], results.encodeExecReadSuccess(3, "e", "p", content));
push("read_not_found", ["p"], results.encodeExecReadFileNotFound(3, "e", "p"));
const notFound = ["File not found: x", "  file not found", "Error: ENOENT: no such file", "cat: x: No such file or directory", "x".repeat(200) + "enoent", "ok"];
const looksNotFound = notFound.map((text) => ({ text, notFound: results.looksLikeFileNotFound(text) }));
for (const [text, after] of [["", false], ["x\ny", true], ["é", false]]) push("write", ["p", text, after], results.encodeExecWriteSuccess(3, "e", "p", text, after));
push("write_error", ["p"], results.encodeExecWriteError(3, "e", "p"));
const grepCases = [
  ["foo", "/repo", "Found 2 matches\n/repo/a.ts:\n  Line 3: foo\n  Line 10:   bar\n/repo/b.ts:\n  Line 1: baz\n  Line x: no", "content"],
  ["x", "", "src/a.ts:12:hello:world\nsrc/b.ts:3:x\nC:/w/c.ts:7:y", ""],
  ["", "", "/repo/a.ts\n/repo/b.ts\nrel.ts", ""],
  ["x", "", "a.ts:1:x\na.ts:2:y\nb.ts:5:z", "count"],
  ["x", "p", "No matches found", "content"],
  ["x", "p", "garbage with spaces here", "content"],
  ["x", "p", "a:1:b", "weird"],
  ["x", "", "Found 1 file\nsome file with space\n/abs/path name", "files_with_matches"],
  ["x", "", "", ""],
  ["x", "", "a.ts:12345678901:x\n:3:y", ""],
];
for (const args of grepCases) push("grep", args, results.encodeExecGrepSuccess(3, "e", ...args));
for (const output of ["Found 3 files\n/a/b.ts\nC:\\x\\y.txt\n\nNo files found\ndir/", ""]) push("ls", ["/a", output], results.encodeExecLsSuccess(3, "e", "/a", output));
push("shell", ["ls", "/w", "out"], results.encodeExecShellSuccess(3, "e", "ls", "/w", "out", 0));
push("mini_swe_bash", ["ls", "/w", "out"], results.encodeExecShellSuccess(3, "e", "ls", "/w", "out", 0, results.ECM_MINI_SWE_BASH_RESULT));
push("shell_stream", ["out", "/w"], results.encodeExecShellStreamResult(3, "e", "out", "/w"));
push("fetch", ["https://x", "body"], results.encodeExecFetchSuccess(3, "e", "https://x", "body"));
push("mcp", ["text", false], results.encodeExecMcpResult(3, "e", "text", false));
push("mcp", ["oops", true], results.encodeExecMcpResult(3, "e", "oops", true));
for (const kind of ["exec_pi_read", "exec_pi_bash", "exec_pi_edit", "exec_pi_write", "exec_pi_grep", "exec_pi_find", "exec_pi_ls"]) {
  push("pi", [kind, "out", false], pi.encodePiExecResult({ kind, execMsgId: 3, execId: "e" }, "out", false));
}
push("pi", ["exec_pi_bash", "bad", true], pi.encodePiExecResult({ kind: "exec_pi_bash", execMsgId: 3, execId: "e" }, "bad", true));

// ── Git diff bridge and answer ──
const gitDiffArgs = [
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3)],
  [encodeUInt32Field(8, 3)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 2)],
  [encodeString(1, "/repo"), encodeString(2, "main"), encodeUInt32Field(8, 3)],
  [encodeString(1, "/repo"), encodeString(3, "base"), encodeUInt32Field(8, 3)],
  [encodeString(1, "/repo"), encodeString(5, "src"), encodeUInt32Field(8, 3)],
  [encodeString(1, "/repo"), encodeUInt32Field(5, 1), encodeUInt32Field(8, 3)],
  [encodeString(1, "/repo"), encodeBoolField(4, true), encodeUInt32Field(8, 3)],
  [encodeString(1, "/repo"), encodeUInt32Field(7, 10), encodeUInt32Field(8, 3)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeUInt32Field(9, 1)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeBoolField(10, true)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeBoolField(11, true)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeBoolField(12, true)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeBoolField(13, true)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeUInt32Field(6, 0)],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeMessage(14, [])],
  [encodeString(1, "/repo"), encodeUInt32Field(8, 3), encodeUInt32Field(15, 5)],
  [encodeString(1, "/repo"), encodeBoolField(4, false), encodeUInt32Field(8, 3)],
];
const gitDiffBridges = [];
for (const args of gitDiffArgs) {
  const payload = execServer(44, args);
  const event = proto.decodeExecServerEvent(Buffer.from(payload, "hex"));
  for (const set of Object.keys(defs)) {
    gitDiffBridges.push({ payload, kind: event.kind, set, bridge: bridge.bridgeCursorGitDiff(event, defs[set]) ?? null });
  }
}
const gitDiffUrl = pathToFileURL(join(dir, "utils/cursorAgentProtobuf/gitDiff.ts")).href;
const { encodeGitDiffResult } = await import(gitDiffUrl);
const diffOutputs = [
  "",
  "  (no output)\n",
  "diff --git a/src/a.ts b/src/a.ts\nindex 1..2 100644\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,3 +1,4 @@ fn main\n line\n-old\n+new\n+added\n\\ No newline at end of file\n",
  "diff --git a/x b/y\n--- /dev/null\n+++ b/y\n@@ -0,0 +1 @@\n+hello\ndiff --git a/z.md b/z.md\n--- a/z.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n",
  "diff --git a/a b/a\nnew file mode 100644\n--- /dev/null\n+++ b/a\n@@ -0,0 +1 @@\n+x\n",
  "diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n",
  "warning: something\ndiff --git a/a b/a\n",
  "diff --git a/a b/a\n--- a/a\n+++ b/a\n",
  "diff --git a/a b/a\n@@ -x +1 @@\n",
  "diff --git a/nob\n@@ -1 +1 @@\n",
  "\ndiff --git a/a b/a\n@@ -1 +1 @@\n-a\n+b\n context\n",
  "diff --git a/é b/é\n@@ -12,0 +13,2 @@\n+é\n++x\n--y\n",
];
const gitDiffResults = diffOutputs.map((output) => ({ output, frame: hex(encodeGitDiffResult(3, "e", output)) }));

// ── Native todo-write bridge ──
const todoItem = (props, required) => ({ type: "object", properties: props, ...(required ? { required } : {}) });
const statusEnum = ["pending", "in_progress", "completed", "cancelled"];
const todoSets = {
  priorityRequired: [fn("todowrite", { todos: { type: "array", description: "list", items: todoItem({ content: str(), status: str({ enum: statusEnum }), priority: str({ enum: ["high", "medium", "low"] }) }, ["content", "status", "priority"]) } }, ["todos"])],
  priorityOptional: [fn("TodoWrite", { todos: { type: "array", items: todoItem({ content: str(), status: str({ enum: statusEnum }), priority: str() }, ["content", "status"]) } }, ["todos"])],
  noCancelled: [fn("todo_write", { todos: { type: "array", items: todoItem({ content: str(), status: str({ enum: ["pending", "in_progress", "completed"] }) }, ["content", "status"]) } })],
  activeForm: [fn("TodoWrite", { todos: { type: "array", items: todoItem({ content: str({ minLength: 1 }), status: str({ enum: statusEnum }), activeForm: str() }, ["content", "status", "activeForm"]) } }, ["todos"])],
  constrained: [fn("todowrite", { todos: { type: "array", minItems: 1, items: todoItem({ content: str(), status: str() }) } }, ["todos"])],
  both: [
    fn("todowrite", { todos: { type: "array", items: todoItem({ content: str(), status: str(), id: str() }, ["content", "status", "id"]) } }),
    fn("todo_write", { todos: { type: "array", items: todoItem({ content: str(), status: str() }) } }, ["todos"]),
  ],
};
const todoDefs = Object.fromEntries(Object.entries(todoSets).map(([name, set]) => [name, proto.openAIToolsToMcpDefs(set)]));
const todoEntry = (content, status, extra = []) => encodeMessage(1, [encodeString(2, content), encodeUInt32Field(3, status), ...extra]);
const completed = (id, todoArgs, toolCallField = 9) =>
  hex(
    encodeMessage(1, [
      encodeMessage(3, [
        ...(id === null ? [] : [encodeBytes(1, Buffer.isBuffer(id) ? id : Buffer.from(id, "utf8"))]),
        encodeMessage(2, [encodeMessage(toolCallField, [encodeMessage(1, todoArgs)])]),
      ]),
    ])
  );
const todoPayloads = [
  completed("t1", [todoEntry("Write tests", 1), todoEntry("Ship", 2)]),
  completed("t2", [todoEntry("Write tests", 3), todoEntry("Ship", 4), encodeBoolField(2, true)]),
  completed("t3", [todoEntry("Write tests", 1), encodeBoolField(2, true)]),
  completed("t4", [todoEntry("Same", 1), todoEntry("Same", 2)]),
  completed("t5", [todoEntry("Bad", 5)]),
  completed("t6", [todoEntry("", 1)]),
  completed(null, [todoEntry("No id", 1)]),
  completed("t8", [todoEntry("Twice", 1), encodeBoolField(2, false), encodeBoolField(2, true)]),
  completed("t9", [todoEntry("Merge len", 1), encodeString(2, "x")]),
  completed("t10", [todoEntry("Extra", 2, [encodeString(1, "id-1"), encodeUInt32Field(4, 9)])]),
  completed("t11", [todoEntry("Not todo", 1)], 7),
  completed(Buffer.from([0xff, 0xfe]), [todoEntry("Bad id", 1)]),
  completed("t13", []),
  completed("t14", [encodeUInt32Field(1, 4), todoEntry("Varint todo", 1)]),
  completed("t15", [todoEntry("Ünïcode ✓", 3)]),
];
const todoHistories = [
  null,
  [{ content: "Write tests", priority: "high" }, { content: "Ship", priority: "low" }],
  [{ content: "Write tests", priority: "urgent" }],
  [{ content: "Write tests" }, { content: "Ship", priority: "medium" }, { content: "Other", priority: "high" }],
  [],
];
const todos = [];
for (const payload of todoPayloads) {
  const deltas = proto.decodeAgentServerMessage(Buffer.from(payload, "hex"));
  const todo = deltas.find((delta) => delta.kind === "native_todo_write") ?? null;
  const bridges = [];
  if (todo) {
    for (const set of Object.keys(todoDefs)) {
      for (const [index, history] of todoHistories.entries()) {
        bridges.push({ set, history: index, bridge: bridge.bridgeCursorNativeTodoWrite(todo, todoDefs[set], history ?? undefined) ?? null });
      }
    }
  }
  todos.push({ payload, kinds: deltas.map((delta) => delta.kind), todo, bridges });
}
const call = (name, args) => ({ id: "c", type: "function", function: { name, arguments: typeof args === "string" ? args : JSON.stringify(args) } });
const historyMessages = [
  [],
  [{ role: "assistant", tool_calls: [call("todowrite", { todos: [{ content: "A", priority: "high" }, { content: "B" }] })] }],
  [{ role: "assistant", tool_calls: [call("TodoWrite", { todos: [{ content: "Old", priority: "low" }] })] }, { role: "user", content: "next" }, { role: "assistant", tool_calls: [call("todo_write", { todos: [{ content: "New", priority: "medium" }] }), call("bash", { command: "ls" })] }],
  [{ role: "assistant", tool_calls: [call("todowrite", { todos: [{ content: "A" }, { content: "A" }] })] }],
  [{ role: "assistant", tool_calls: [call("todowrite", { todos: [{ content: "A", priority: "" }] })] }],
  [{ role: "assistant", tool_calls: [call("todowrite", { todos: [{ content: "A", priority: null }] })] }],
  [{ role: "assistant", tool_calls: [call("todowrite", "{not json")] }],
  [{ role: "assistant", tool_calls: [call("todowrite", { items: [] })] }],
  [{ role: "assistant", tool_calls: [{ id: "x", type: "function", function: { name: "", arguments: "{}" } }] }],
  [{ role: "assistant", tool_calls: [call("todowrite", { todos: [{ content: "Kept" }] })] }, { role: "assistant", tool_calls: [{ id: "x", function: { name: "bash" } }] }],
  [{ role: "assistant", tool_calls: [call("todowrite", { todos: [] })] }],
  [{ role: "assistant", tool_calls: "nope" }, { role: "tool", tool_calls: [call("todowrite", { todos: [{ content: "T" }] })] }],
  [{ role: "assistant", tool_calls: [call("todowrite", { todos: [{ content: 5 }] })] }],
];
const todoHistoryCases = historyMessages.map((messages) => ({ messages, history: bridge.extractLatestTodoHistory(messages) ?? null }));

// ── Images (utils/cursorImages.ts, cut by name; imageEncoding.ts) ──
const imagesSource = readFileSync(join(root, "utils/cursorImages.ts"), "utf8");
const imageHelpersUrl = copy(
  "utils/cursorImageHelpers.ts",
  [
    "class CursorImageError extends Error {}",
    imagesSource.match(/export const MAX_CURSOR_IMAGE_DECODE_BYTES = [^;]+;/)[0].replace(/^export /, ""),
    cut(imagesSource, "estimatedBase64DecodedBytes"),
    cut(imagesSource, "decodeDataUrl"),
    cut(imagesSource, "sniffCursorImageFormat"),
    cut(imagesSource, "sniffCursorImageDimensions"),
    cut(imagesSource, "extractImageUrls"),
    "export { decodeDataUrl, sniffCursorImageFormat, sniffCursorImageDimensions, extractImageUrls };",
  ].join("\n")
);
const imageHelpers = await import(imageHelpersUrl);
const { encodeSelectedImageBody } = await import(pathToFileURL(join(dir, "utils/cursorAgentProtobuf/imageEncoding.ts")).href);
const dataUrlInputs = [
  "data:image/png;base64,iVBORw0KGgo=",
  "data:image/png;base64,",
  "data:text/plain;base64,QUJD",
  "data:image/png,abc",
  "data:;base64,QUJD",
  "data:IMAGE/PNG;BASE64,QUJD",
  "data:image/png;base64,QU JD\nRA==",
  "data:image/png;base64,QUJ",
  "data:image/png;base64,QR==",
  "data:image/png;base64,QQ==",
  "data:image/png;base64,Q===",
  "data:image/png;base64,QU-D",
  "data:image/png",
  "data:image/png;charset=utf-8;base64,QUJD",
  "data:image/png;base64,====",
  "data:image/png;base64,QUJD ",
  "data: image/webp ;base64,QUJD",
  "data:image/png;base64,QUJDRA=",
];
const dataUrls = dataUrlInputs.map((url) => {
  try {
    const { data, mimeType } = imageHelpers.decodeDataUrl(url);
    return { url, result: { data: hex(data), mimeType } };
  } catch (err) {
    return { url, result: { error: err.message } };
  }
});
const png = (w, h) => Buffer.concat([Buffer.from("89504e470d0a1a0a0000000d49484452", "hex"), Buffer.from([w >>> 24, (w >>> 16) & 255, (w >>> 8) & 255, w & 255, h >>> 24, (h >>> 16) & 255, (h >>> 8) & 255, h & 255])]);
const riff = (fourcc, body) => Buffer.concat([Buffer.from("RIFF"), Buffer.alloc(4), Buffer.from("WEBP"), Buffer.from(fourcc), body]);
const sniffInputs = [
  png(640, 480),
  png(0, 480),
  Buffer.from("89504e470d0a1a0a", "hex"),
  Buffer.from("474946383961400030000000", "hex"),
  Buffer.from("474946383761", "hex"),
  riff("VP8X", Buffer.from("0a000000100000003f00001f0000", "hex")),
  riff("VP8 ", Buffer.from("000000000000009d012a80020001", "hex")),
  riff("VP8 ", Buffer.from("000000000000009d012b80020001", "hex")),
  riff("VP8L", Buffer.from("000000002f3f80ff000000000000", "hex")),
  riff("VP8L", Buffer.from("000000002e3f80ff000000000000", "hex")),
  riff("ABCD", Buffer.alloc(14)),
  Buffer.from("ffd8ffe000104a46494600010100000100010000ffc0001108000200030301220002110103110100", "hex"),
  Buffer.from("ffd8ffd0ffc2001108001000200301220002110103110100", "hex"),
  Buffer.from("ffd8ffe00001ffc000110800020003", "hex"),
  Buffer.from("ffd8ffd9", "hex"),
  Buffer.from("00010203", "hex"),
];
const sniff = sniffInputs.map((data) => ({
  data: hex(data),
  format: imageHelpers.sniffCursorImageFormat(data) ?? null,
  dims: imageHelpers.sniffCursorImageDimensions(data) ?? null,
}));
const extractContents = [
  "plain",
  [{ type: "text", text: "hi" }, { type: "image_url", image_url: "data:image/png;base64,QUJD" }, { type: "image_url", image_url: { url: "https://example.com/a.png", detail: "high" } }],
  [{ type: "image_url", image_url: {} }, { type: "image_url" }, null, "str", { type: "image_url", image_url: { url: 5 } }, { type: "image_url", image_url: ["x"] }],
  [],
];
const extract = extractContents.map((content) => ({ content, urls: imageHelpers.extractImageUrls(content) }));
const imageData = Buffer.from("ffd8ffe000104a46494600010100000100010000ffd9", "hex");
const selectedInputs = [
  { data: imageData, mimeType: "image/jpeg", width: 3, height: 2, uuid: "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee" },
  { data: Buffer.from("x"), mimeType: "image/webp", uuid: "u-1" },
  { data: Buffer.from("gif"), mimeType: "image/gif", width: 0, height: 5, uuid: "u-2" },
  { data: Buffer.from("png"), mimeType: "image/png", width: 7, height: 9, uuid: "u-3" },
  { data: Buffer.from("odd"), mimeType: "IMAGE/JPG", width: 1, height: 1, uuid: "u-4" },
];
const selected = selectedInputs.map((input) => ({
  data: hex(input.data),
  mimeType: input.mimeType,
  ...(input.width === undefined ? {} : { width: input.width, height: input.height }),
  uuid: input.uuid,
  body: hex(encodeSelectedImageBody(input)),
  blob: createHash("sha256").update(input.data).digest("hex"),
}));
const images = {
  dataUrls,
  sniff,
  extract,
  selected,
  request: {
    data: hex(imageData),
    frame: hex(proto.buildAgentRequestBody({ modelId: "composer-2.5", userText: "describe", images: [selectedInputs[0]], ...ids })),
  },
};

writeFileSync(
  process.argv[3],
  JSON.stringify(
    { directive: TOOL_COMMIT_DIRECTIVE, values, tools, toolChoice, platforms, bridges, held, looksNotFound, gitDiffBridges, gitDiffResults, todoSets, todos, todoHistoryCases, images },
    (_, value) => (typeof value === "bigint" ? Number(value) : value),
    1
  ) + "\n"
);
