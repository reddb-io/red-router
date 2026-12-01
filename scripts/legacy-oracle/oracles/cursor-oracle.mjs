// Legacy Cursor executor pieces: the agent.v1 protobuf codec and Connect
// framing (open-sse/utils/cursorAgentProtobuf.ts and its modules), the
// built-in exec rejections (executors/cursor/execRejections.ts), the prompt
// assembly helpers (executors/cursor/prompt.ts), the error classification
// (executors/cursor/cursorErrors.ts), the Composer thinking split
// (executors/cursor/composer.ts), CursorExecutor's JSON error frame reader
// (tryParseJsonError in executors/cursor.ts), the Connect end-of-stream error
// (executors/cursor/streamDriver.ts) and the usage token estimate
// (estimateTokenCount in utils/usageTracking.ts).
//
// The modules are copied with their relative layout and run with Node's type
// stripping; the functions of the executor and usage modules are cut out by
// name. argv[2] is the legacy open-sse directory, argv[3] the output file.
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

const dir = join(tmpdir(), "red-router-oracle", "cursor");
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
const rejectionsUrl = copy("executors/cursor/execRejections.ts");
const promptUrl = copy("executors/cursor/prompt.ts");
const errorsUrl = copy("executors/cursor/cursorErrors.ts");
const composerUrl = copy("executors/cursor/composer.ts");
const cursor = read("executors/cursor.ts");
const helpersUrl = copy(
  "executors/cursorHelpers.ts",
  [
    `import { classifyCursorError } from "./cursor/cursorErrors.ts";`,
    cut(cursor, "tryParseJsonError"),
    "export { tryParseJsonError };",
    cut(read("executors/cursor/streamDriver.ts"), "connectEndStreamError"),
    "export { connectEndStreamError };",
    cut(read("utils/usageTracking.ts"), "estimateTokenCount"),
    "export { estimateTokenCount };",
  ].join("\n")
);

const proto = await import(protoUrl);
const wire = await import(wireUrl);
const { buildExecRejection } = await import(rejectionsUrl);
const { buildCursorOutputConstraints } = await import(promptUrl);
const { classifyCursorError, resolveCursorEmptyTurnError } = await import(errorsUrl);
const { visibleComposerContentFromThinking, composerReasoningRemainder } = await import(composerUrl);
const { tryParseJsonError, connectEndStreamError, estimateTokenCount } = await import(helpersUrl);

const hex = (buffer) => Buffer.from(buffer).toString("hex");
const { encodeMessage, encodeString, encodeUInt32Field, encodeBoolField } = wire;

// ── Requests: model resolution, effort and the AgentClientMessage frame ──
const models = [
  "", "auto", "auto-cost", "auto-balance", "auto-intelligence", "composer-2.5", "Composer-2-5",
  "composer-2.5-fast", "composer-latest-fast", "composer-2-fast", "claude-opus-4-8-high",
  "claude-opus-4-8", "claude-4.6-sonnet-high-thinking-1m", "claude-opus-4-8-thinking-max-fast-1m",
  "claude-fable-5-1-thinking-low-1m", "claude-sonnet-5-medium-1m", "claude-sonnet-5-medium-fast-1m",
  "gpt-5.5-high", "gpt-5.6-sol-none-1m", "gpt-5.6-terra-xhigh-1m", "gpt-5.5", "gpt-5.5-medium-fast",
  "grok-4.5-high", "grok-4.5-fast-high", "cursor-grok-4.5-high-fast", "cursor-grok-4.5-fast",
  "cursor-grok-4.5", "gemini-3-pro", "claude-sonnet-4-5", "gpt-5.1-codex-high",
];
const efforts = [undefined, "high", "none", "max", "bogus"];
const requests = [];
for (const modelId of models) {
  for (const reasoningEffort of efforts) {
    const input = {
      modelId,
      reasoningEffort,
      userText: "Hello \u00e9 \u{1F600}",
      conversationId: "11111111-2222-4333-8444-555555555555",
      messageId: "66666666-7777-4888-9999-000000000000",
    };
    requests.push({ ...input, reasoningEffort: reasoningEffort ?? null, frame: hex(proto.buildAgentRequestBody(input)) });
  }
}

// ── User text: flattenMessages plus the OUTPUT CONSTRAINTS block ──
const bodies = [
  { messages: [{ role: "user", content: "hi" }] },
  { messages: [{ role: "system", content: "Be terse." }, { role: "user", content: "hi" }] },
  {
    messages: [
      { role: "system", content: [{ type: "text", text: "A" }, { type: "text", text: "B" }] },
      { role: "developer", content: "dev note" },
      { role: "user", content: [{ type: "text", text: "first" }, { type: "image_url", image_url: { url: "x" } }] },
      { role: "assistant", content: "answer" },
      { role: "user", content: "second" },
    ],
  },
  {
    messages: [
      { role: "user", content: "weather?" },
      { role: "assistant", content: null, tool_calls: [{ id: "call_1", type: "function", function: { name: "get_weather", arguments: "{\"city\":\"Paris\"}" } }] },
      { role: "tool", tool_call_id: "call_1", content: "sunny" },
      { role: "user", content: "" },
    ],
  },
  { messages: [{ role: "user", content: "x" }], max_tokens: 128.7, stop: "END" },
  { messages: [{ role: "user", content: "x" }], max_completion_tokens: 64, max_tokens: 9, stop: ["A", "", "B"] },
  { messages: [{ role: "user", content: "x" }], response_format: { type: "json_object" } },
  { messages: [{ role: "user", content: "x" }], response_format: { type: "json_schema", json_schema: { name: "n", schema: { type: "object", properties: { a: { type: "string" } } } } } },
  { messages: [{ role: "user", content: "x" }], response_format: { type: "json_schema", schema: { b: 1 } } },
  { messages: [{ role: "user", content: "x" }], response_format: { type: "json_schema" }, max_tokens: 0, stop: [] },
  { messages: [{ role: "assistant", content: "only" }] },
  { messages: [] },
];
const userText = bodies.map((body) => ({
  body,
  text: proto.flattenMessages(body.messages) + buildCursorOutputConstraints(body),
}));

// ── Exec channel: decoded events and the frames answering them ──
const execServer = (variantField, variant, { id = 7, execId = "exec-9", extra = [] } = {}) =>
  hex(
    encodeMessage(2, [
      encodeUInt32Field(1, id),
      ...(execId ? [encodeString(15, execId)] : []),
      encodeMessage(19, [encodeString(2, "span")]),
      ...extra,
      encodeMessage(variantField, variant),
    ])
  );
const shell = [encodeString(1, "ls -la"), encodeString(2, "/work"), encodeUInt32Field(3, 30), encodeBoolField(11, true)];
const execPayloads = [
  execServer(10, [], { execId: "" }),
  execServer(7, [encodeString(1, "src/a.ts"), encodeUInt32Field(4, 2)]),
  execServer(3, [encodeString(1, "b.txt"), encodeString(2, "body"), encodeUInt32Field(4, 1)]),
  execServer(4, [encodeString(1, "gone.txt")]),
  execServer(8, [encodeString(1, "dir")]),
  execServer(5, [encodeString(1, "TODO"), encodeString(2, "src"), encodeString(4, "content")]),
  execServer(9, []),
  execServer(2, shell),
  execServer(14, shell),
  execServer(16, shell),
  execServer(52, shell),
  execServer(20, [encodeString(1, "https://example.com")]),
  execServer(23, [encodeString(1, "stdin")]),
  execServer(17, [], { execId: "" }),
  execServer(36, [encodeString(1, ""), encodeString(1, "srv")], { execId: "" }),
  execServer(36, [], { id: 3, execId: "" }),
  execServer(18, [encodeString(2, "mcp://r")]),
  execServer(21, []),
  execServer(22, []),
  execServer(27, [encodeMessage(1, [encodeMessage(5, [])])]),
  execServer(27, [encodeMessage(1, [encodeMessage(10, [])])]),
  execServer(28, [encodeString(6, "agent-1")]),
  execServer(29, [encodeString(1, "secret.txt")]),
  execServer(30, []),
  execServer(31, []),
  execServer(37, [encodeString(1, "agent-2")]),
  execServer(38, []),
  execServer(40, [encodeString(1, "c.canvas")]),
  execServer(41, []),
  execServer(42, []),
  execServer(43, []),
  execServer(44, [encodeString(1, "/repo")]),
  execServer(53, []),
  execServer(54, []),
  execServer(56, [encodeString(1, "src-agent")]),
  execServer(45, [encodeString(1, "p")]),
  execServer(46, [encodeString(1, "echo")]),
  execServer(47, [encodeString(1, "p")]),
  execServer(48, [encodeString(1, "p")]),
  execServer(49, [encodeString(1, "x")]),
  execServer(50, [encodeString(1, "*.ts")]),
  execServer(51, [encodeString(1, ".")]),
  execServer(99, [encodeString(1, "future")]),
  execServer(11, [encodeString(5, "tool")]),
];
const exec = execPayloads.map((payload) => {
  const event = proto.decodeExecServerEvent(Buffer.from(payload, "hex"));
  let answer = null;
  if (event?.kind === "exec_request_context") answer = proto.encodeRequestContextResponse(event.execMsgId, event.execId, []);
  else if (event?.kind === "exec_list_mcp_resources") answer = proto.encodeExecListMcpResourcesResult(event.execMsgId, event.execId);
  else if (event?.kind === "exec_mcp_state") {
    const server = event.serverIdentifiers.find((id) => id.trim().length > 0) ?? proto.OMNIROUTE_MCP_SERVER_IDENTIFIER;
    answer = proto.encodeMcpStateResponse(event.execMsgId, event.execId, server, []);
  } else if (event) answer = buildExecRejection(event);
  return {
    payload,
    kind: event?.kind ?? null,
    variant: event?.kind === "exec_unknown" ? event.variantField : null,
    hookField: event?.kind === "exec_execute_hook" ? event.hookField : null,
    answer: answer ? hex(answer) : null,
  };
});

// ── KV channel ──
const kvServer = (body) => hex(encodeMessage(4, body));
const blobId = Buffer.from("ab01", "hex");
const kvPayloads = [
  kvServer([encodeUInt32Field(1, 5), encodeMessage(2, [wire.encodeBytes(1, blobId)]), wire.encodeBytes(4, Buffer.from("meta"))]),
  kvServer([encodeMessage(2, [wire.encodeBytes(1, blobId)])]),
  kvServer([encodeUInt32Field(1, 6), encodeMessage(3, [wire.encodeBytes(1, blobId), wire.encodeBytes(2, Buffer.from("{\"x\":1}"))])]),
  kvServer([encodeUInt32Field(1, 8)]),
];
const stored = new Map([[blobId.toString("hex"), Buffer.from("stored-blob")]]);
const kv = kvPayloads.map((payload) => {
  const event = proto.decodeKvServerEvent(Buffer.from(payload, "hex"));
  let answer = null;
  if (event?.kind === "kv_get_blob") answer = proto.encodeKvGetBlobResult(event.kvId, stored.get(event.blobId.toString("hex")) ?? Buffer.alloc(0), event.requestMetadata);
  if (event?.kind === "kv_set_blob") answer = proto.encodeKvSetBlobResult(event.kvId, event.requestMetadata);
  return { payload, kind: event?.kind ?? null, answer: answer ? hex(answer) : null };
});

// ── Interaction updates ──
const update = (parts) => hex(encodeMessage(1, parts));
const updates = [
  update([encodeMessage(1, [encodeString(1, "Hel")]), encodeMessage(1, [encodeString(1, "lo")])]),
  update([encodeMessage(4, [encodeString(1, "think")]), encodeMessage(5, [])]),
  update([encodeMessage(8, [encodeUInt32Field(1, 12)])]),
  update([encodeMessage(14, [encodeUInt32Field(1, 10), encodeUInt32Field(2, 4), encodeUInt32Field(3, 2), encodeUInt32Field(5, 1)])]),
  update([encodeMessage(14, [])]),
  update([encodeMessage(13, []), encodeMessage(2, []), encodeMessage(3, []), encodeMessage(77, [])]),
  hex(Buffer.concat([encodeMessage(4, [encodeUInt32Field(1, 1)]), encodeMessage(1, [encodeMessage(1, [encodeString(1, "x")])])])),
].map((payload) => ({ payload, deltas: proto.decodeAgentServerMessage(Buffer.from(payload, "hex")) }));

// ── Error text ──
const errorTexts = [
  "resource_exhausted: request too large", "RESOURCE_EXHAUSTED: quota", "Too Many Requests", "AI Model Not Found",
  "model not found, reset after 3h", "Unauthenticated: bearer=abc123 token", "permission_denied", "service unavailable",
  "invalid argument", "deadline exceeded", "ECONNRESET at /home/user/app.js", "GOAWAY received", "something else",
  "Cursor authentication failed: already prefixed", "", "eyJabcdefghijklmnop.eyJpayload.signature leaked",
  "tool catalog too large and rate limit", "C:\\Users\\me\\secret failed", "x".repeat(600),
];
const errors = errorTexts.map((text) => ({ text, classified: classifyCursorError(text) }));
const emptyTurn = [
  { upstreamMessage: null },
  { upstreamMessage: "  quota exceeded " },
].map((options) => ({ options, classified: resolveCursorEmptyTurnError(options) }));
const jsonErrors = [
  "{\"error\":{\"code\":\"resource_exhausted\",\"message\":\"Too many\"}}",
  "{\"error\":{\"code\":\"unauthenticated\",\"message\":\"Unauthenticated: bad\"}}",
  "{\"error\":{\"details\":[{\"debug\":{\"details\":{\"title\":\"Usage limit\",\"detail\":\"d\"}}}]}}",
  "{\"error\":{\"code\":\"internal\"}}",
  "{\"error\":{\"code\":5}}",
  "{\"ok\":true}",
  "{\"error\":",
  "x{\"error\":1}",
].map((text) => ({ text, parsed: tryParseJsonError(Buffer.from(text)) }));
const endStream = [
  "{}", "{\"error\":{\"code\":\"unavailable\",\"message\":\"down\"}}", "{\"error\":{}}",
  `{"error":{"message":"${"m".repeat(250)}"}}`, "{\"error\":null}", "not json", "{\"metadata\":{}}",
].map((text) => ({ text, error: connectEndStreamError(Buffer.from(text)) }));

// ── Composer ──
const thinkings = [
  "", "plain reasoning", "reason</think>  Hello", "a</think>b</think>  <｜final｜> Answer <｜/final｜> ",
  "a</think><|final|>x<|/final|>", "a</think> <", "a</think> <｜fin", "a</think> <b>bold</b>", "a</think>  ",
];
const composer = thinkings.map((thinking) => ({
  thinking,
  visible: visibleComposerContentFromThinking(thinking),
  remainder: composerReasoningRemainder(thinking),
}));

// ── Token estimate ──
const estimateTexts = [
  "", "hello world", "camelCaseWords and snake_case", "{\"model\":\"m\",\"messages\":[{\"role\":\"user\",\"content\":\"hi\"}]}",
  "\u4f60\u597d\u4e16\u754c abc", "caf\u00e9 na\u00efve", "\u{20001}\u{1F600} x", "\u00a0\u2003tab\tnew\nline",
];
const estimates = estimateTexts.map((text) => ({ text, tokens: estimateTokenCount(text) }));

writeFileSync(
  process.argv[3],
  JSON.stringify({ requests, userText, exec, kv, updates, errors, emptyTurn, jsonErrors, endStream, composer, estimates }, (_, value) =>
    typeof value === "bigint" ? Number(value) : value, 1) + "\n"
);
