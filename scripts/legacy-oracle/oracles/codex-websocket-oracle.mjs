// Legacy Codex WebSocket frame encoding (open-sse/executors/codex.ts
// encodeResponseSseEvent, toCodexResponseFailedEvent, toStatusCode,
// looksLikeQuotaOrRateLimit, codexDropNonstandardEvents) with
// projectCodexPublicError (open-sse/utils/codexPublicError.ts) and the
// synthetic failure frame (open-sse/utils/responsesSequence.ts). The functions
// are cut out of their sources by name; sanitizeErrorMessage is the identity
// (the fixed public message is plain text) and the synthetic failure id is
// pinned. argv[2] is the legacy open-sse directory, argv[3] the output file.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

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

const codex = read("executors/codex.ts");
const publicError = read("utils/codexPublicError.ts").replace(
  'import { sanitizeErrorMessage } from "./error.ts";',
  "const sanitizeErrorMessage = (message: string) => message;"
);
const sequenceSource = read("utils/responsesSequence.ts");
const sequence = sequenceSource.replace(
  "export " + cut(sequenceSource, "buildSyntheticResponsesFailureId"),
  'export function buildSyntheticResponsesFailureId(): string { return "resp_error_fixed"; }'
);
if (!sequence.includes("resp_error_fixed")) throw new Error("the failure id was not pinned");
const module = [
  publicError,
  sequence,
  ...["toStatusCode", "looksLikeQuotaOrRateLimit", "toCodexResponseFailedEvent", "codexDropNonstandardEvents", "encodeResponseSseEvent"].map(
    (name) => cut(codex, name)
  ),
  "export { encodeResponseSseEvent };",
].join("\n");
const dir = join(tmpdir(), "red-router-oracle", "codex-websocket");
mkdirSync(dir, { recursive: true });
writeFileSync(join(dir, "codexWebsocket.ts"), module);
delete process.env.OMNIROUTE_CODEX_DROP_NONSTANDARD_EVENTS;
const legacy = await import(pathToFileURL(join(dir, "codexWebsocket.ts")).href);

const frames = [
  '{"type":"response.created","response":{"id":"resp_1"}}',
  '{"type":"response.output_text.delta","delta":"hi"}',
  '{"type":"response.completed","response":{"id":"resp_1","status":"completed"}}',
  '{"type":"codex.rate_limits","primary":{"used_percent":3}}',
  '{"type":"  response.in_progress  "}',
  '{"type":""}',
  '{"delta":"no type"}',
  "not json",
  "   ",
  "",
  '{"type":"error","error":{"type":"invalid_request_error","code":"context_length_exceeded","message":"too long","status":400}}',
  '{"type":"error","error":{"code":"usage_limit_reached","message":"The usage limit has been reached"}}',
  '{"type":"error","code":"rate_limit_exceeded","message":"Rate limit reached","status_code":"429"}',
  '{"type":"error","error":{"type":"server_error","message":"boom"},"status":503}',
  '{"type":"error","message":"plain"}',
  '{"type":"response.failed","response":{"id":"resp_9","status":"failed","error":{"code":"server_is_overloaded","message":"busy"},"status_code":503}}',
  '{"type":"response.failed","response":{"id":"resp_9","error":{"code":"insufficient_quota","type":"insufficient_quota"}}}',
  '{"type":"response.failed","response":{"error":{"code":"secret_internal_code","type":"weird"}},"status":"700"}',
  '{"type":"response.failed","response":{"error":"not an object"},"error":{"code":"invalid_api_key"},"status":401}',
];
const encoded = frames.map((raw) => [raw, legacy.encodeResponseSseEvent(raw)]);

const failures = ["upstream_websocket_connect_failed", "upstream_websocket_error", "upstream_websocket_closed"].map((code) => [
  code,
  legacy.buildSyntheticResponsesFailedEvent({
    id: null,
    status: "failed",
    error: legacy.projectCodexPublicError({ status: 502, code, type: "provider_error" }),
  }),
]);

const projections = [];
for (const status of [null, 400, 401, 403, 413, 429, 499, 500, 502, 503, 504, 599, 600, 404]) {
  for (const code of [undefined, "rate_limit_exceeded", "upstream_server_error", "context_length_exceeded", "upstream_websocket_closed", "made_up", 5]) {
    projections.push([status, code ?? null, legacy.projectCodexPublicError({ status, code, type: "x" })]);
  }
}

writeFileSync(process.argv[3], JSON.stringify({ encoded, failures, projections }));
console.log("ok", encoded.length, failures.length, projections.length);
