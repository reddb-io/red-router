// Legacy toJsonErrorPayload (src/shared/utils/upstreamError.ts) over raw
// upstream error bodies, as the embeddings handler passes them. The module has
// no imports, so Node's own type stripping loads it without hooks. Object
// entries of `errors` keep one key each: serde_json sorts keys.
import { writeFileSync } from "node:fs";
const m = await import(process.argv[2]);
const bodies = [
  "",
  "   ",
  "upstream exploded",
  "  padded text  ",
  "42",
  "true",
  "null",
  '"quoted text"',
  '"{\\"error\\":\\"nested json string\\"}"',
  "[]",
  '[{"message":"in array"}]',
  "{}",
  '{"error":"plain string error"}',
  '{"error":""}',
  '{"error":null,"message":"top message"}',
  '{"error":0,"detail":"top detail"}',
  '{"error":{"message":"OpenAI style","type":"invalid_request_error","code":"model_not_found"}}',
  '{"error":{"message":""}}',
  '{"error":{"detail":"nested detail","code":42}}',
  '{"error":{"detail":"  trimmed detail  ","type":"","code":0}}',
  '{"error":{"errors":["first"," second ",{"message":"third"},{"reason":"x"},7,null]}}',
  '{"error":{"errors":[]},"message":"ignored"}',
  '{"error":{"name":"ValidationError"}}',
  '{"error":{"status":"NOT_FOUND"}}',
  '{"error":[{"message":"array error"}]}',
  '{"error":true,"name":"TopName"}',
  '{"detail":"Not Found"}',
  '{"detail":[{"msg":"field required"}]}',
  '{"errors":[{"message":"cloudflare says no"}],"success":false}',
  '{"message":"has message","type":"x"}',
  '{"message":null}',
  '{"name":"  ","detail":"","errors":["",""]}',
  '{"type":"rate_limit","code":"429","name":"RateLimit"}',
  "{not json",
  "<html>502 Bad Gateway</html>",
];
writeFileSync(
  process.argv[3],
  JSON.stringify(bodies.map((body) => [body, m.toJsonErrorPayload(body, "Embedding provider error")]))
);
console.log("ok", bodies.length);
