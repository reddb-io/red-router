// Offline build input for the native operation catalog. Regenerate the Rust route
// inventory first. The daemon never reads a user's YAML or executes TypeScript.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { load } from "js-yaml";
import { stripTypeScriptTypes } from "node:module";
import { fileURLToPath } from "node:url";

const [, , root, output] = process.argv;
const repo = fileURLToPath(new URL("../../../", import.meta.url));
const source = readFileSync(join(root, "src/app/api/openapi/spec/route.ts"), "utf8");
const start = source.indexOf("export function generateExampleFromSchema(");
const end = source.indexOf("export async function GET(", start);
if (start < 0 || end < start) throw new Error("Legacy example generator changed");
const js = stripTypeScriptTypes(source.slice(start, end));
const { generateExampleFromSchema } = await import(
  "data:text/javascript;base64," + Buffer.from(js).toString("base64")
);
const spec = load(readFileSync(join(root, "docs/openapi.yaml"), "utf8"));
const { rustRoutes } = JSON.parse(
  readFileSync(join(repo, "config/upstream/legacy-rust-parity.json"), "utf8")
);
const schemas = {};
const examples = {};
const operations = [];

// serde_json's default maps sort keys. Preserve the order used to pick optional
// fields and retain only the schemas reachable from these request bodies.
function schema(input) {
  if (!input || typeof input !== "object") return input;
  const result = {};
  for (const key of [
    "type",
    "enum",
    "example",
    "default",
    "minimum",
    "format",
    "required",
    "$ref",
  ]) {
    if (input[key] !== undefined) result[key] = input[key];
  }
  if (input.$ref?.startsWith("#/components/schemas/")) {
    const name = input.$ref.slice("#/components/schemas/".length);
    if (!Object.hasOwn(schemas, name)) {
      schemas[name] = null;
      schemas[name] = schema(spec.components.schemas[name]);
    }
  }
  if (input.items) result.items = schema(input.items);
  for (const key of ["oneOf", "anyOf", "allOf"]) {
    if (input[key]) result[key] = input[key].map(schema);
  }
  if (input.properties) {
    result.order = Object.keys(input.properties);
    result.properties = Object.fromEntries(
      Object.entries(input.properties).map(([k, v]) => [k, schema(v)])
    );
  }
  return result;
}

// The old descriptions for these operations include Next.js settings,
// deployment ports, provider promises or authentication rules that are
// specific to that implementation. Keep only the portable contract.
const descriptions = new Map([
  ["GET /v1/models", "List models visible to this client."],
  ["POST /v1/multimodal-embeddings", "An alias for POST /v1/embeddings."],
  ["POST /v1/ocr", "Extract text from a document or image."],
  ["POST /v1/session-leases", "Acquire, inspect, renew or release an exclusive connection lease."],
  ["POST /v1/audio/translations", "Translate uploaded audio to English."],
  ["POST /v1/search", "Search using a configured provider."],
  [
    "GET /v1/explain/routing",
    "Read recent routing events and quality measurements for providers and models.",
  ],
  ["GET /v1/ws", "Upgrade to a WebSocket for chat requests and cancellation."],
]);

for (const route of rustRoutes) {
  if (!route.path.startsWith("/v1/")) continue;
  const path = route.path.replace("{*model}", "{model}");
  for (const method of route.methods) {
    if (!["GET", "POST", "PUT", "PATCH", "DELETE"].includes(method)) continue;
    // The MCP GET and DELETE registrations deliberately return 405.
    if (path === "/v1/mcp" && method !== "POST") continue;
    const op = spec.paths["/api" + path]?.[method.toLowerCase()];
    if (op?.["x-internal"]) continue;
    const json = op?.requestBody?.content?.["application/json"];
    const first = Object.values(json?.examples ?? {})[0];
    const example = json?.example !== undefined ? json.example : (first?.value ?? first);
    const tags = op?.tags?.length ? op.tags : [path.split("/")[2]];
    const body = example !== undefined ? { example } : schema(json?.schema);
    if (body)
      examples[method + " " + path] = generateExampleFromSchema(
        example !== undefined ? { example } : json.schema,
        spec.components.schemas
      );
    operations.push({
      method,
      path,
      tags,
      summary: op?.summary ?? "",
      description: descriptions.get(method + " " + path) ?? op?.description ?? "",
      parameters: op?.parameters ?? [],
      requestBody: !!op?.requestBody,
      body,
      responses: Object.keys(op?.responses ?? {}),
      loopbackOnly: !!op?.["x-loopback-only"],
      alwaysProtected: !!op?.["x-always-protected"],
      internal: false,
      documented: !!op,
    });
  }
}
if (!operations.length || !Object.keys(examples).length) throw new Error("Missing API references");
writeFileSync(output, JSON.stringify({ operations, schemas }, null, 2) + "\n");
const exampleFile = output.replace(/(\.json)?$/, "_oracle.json");
writeFileSync(exampleFile, JSON.stringify(examples, null, 2) + "\n");
