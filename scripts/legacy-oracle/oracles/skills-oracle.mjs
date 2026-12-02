// Skills injection (src/lib/skills/injection.ts and the tool sort and format
// mapping of open-sse/handlers/chatCore/memorySkillsInjection.ts), pinned for
// rust/red-routerd/src/skill_injection.rs.
//
// The modules import the registry, the logger and the memory layer, so each
// one is transpiled from source with its imports replaced by stubs; the
// registry stub lists the skills of the case.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const ts = require("typescript");
const root = process.argv[2];

const STUBS = `
const logger = () => ({ info() {}, debug() {}, warn() {}, error() {} });
const registryState = { skills: [] };
const skillRegistry = { list: () => registryState.skills, loadFromDatabase: async () => {} };
const FORMATS = { OPENAI: "openai", OPENAI_RESPONSES: "openai-responses", CLAUDE: "claude", GEMINI: "gemini" };
`;

function load(relative, extra = "") {
  let source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  new Function("exports", "Buffer", `${STUBS}\n${js}\n${extra}`)(exports, Buffer);
  return exports;
}

const injection = load("src/lib/skills/injection.ts", "exports.registryState = registryState;");
const chatCore = load("open-sse/handlers/chatCore/memorySkillsInjection.ts");

const clean = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));

const encode = [
  ["lint", "1.0.0"],
  ["web search", "2.1.3"],
  ["ünïcode", "1.0.0"],
  ["a/b", "0.0.1"],
  ["dash-and_under", "10.0.0"],
].map(([name, version]) => {
  const encoded = injection.encodeSkillToolName(name, version);
  return [name, version, encoded, injection.decodeSkillToolName(encoded)];
});
const decodeOnly = ["plain", "omr_skill_", "omr_skill_!!!", "omr_skill_bGludEAxLjAuMA"].map((name) => [
  name,
  injection.decodeSkillToolName(name),
]);

const skill = (overrides) => ({
  id: overrides.name,
  apiKeyId: "key-a",
  name: "skill",
  version: "1.0.0",
  description: "",
  schema: { input: {}, output: {} },
  handler: "h",
  enabled: true,
  mode: "on",
  tags: [],
  installCount: 0,
  ...overrides,
});

const schemas = [
  { text: { type: "string" } },
  { content: "string", count: "number" },
  { type: "object", properties: { opts: { limit: { type: "number" } } } },
  { type: "object", properties: { a: { type: "string", required: true }, b: { type: "string", required: false } } },
  { opts: { limit: "number", title: "Limit", nested: { deep: "boolean" } } },
  { type: "object", properties: { topic: "string" }, $defs: { x: { y: "integer" } } },
  { type: "object", required: ["z"], properties: { z: { required: true, type: "string" }, w: { type: "array", items: { q: { type: "string" } } } } },
  { description: "keyword only", title: "foo" },
  {},
];

const fixture = [
  skill({ name: "lint", description: "Lint source code files", tags: ["devops"], schema: { input: schemas[0], output: {} } }),
  skill({ name: "webSearch", mode: "auto", description: "Search the web for pages", tags: ["search", "openai"], installCount: 3 }),
  skill({ name: "sql-assistant", mode: "auto", description: "Write SQL queries for postgres", tags: ["database"], installCount: 1 }),
  skill({ name: "claude-helper", mode: "auto", description: "Helps claude models", tags: ["claude"] }),
  skill({ name: "disabled", mode: "on", enabled: false, description: "never" }),
  skill({ name: "off-skill", mode: "off", description: "never offered" }),
  skill({ name: "git tool", version: "2.0.0", description: "Run git commands", tags: [] }),
  ...schemas.slice(1).map((input, index) => skill({ name: `schema${index + 1}`, description: `schema case ${index + 1}`, schema: { input, output: {} } })),
];

const autoFixture = [
  skill({ name: "webSearch", mode: "auto", description: "Search the web for pages", tags: ["search", "openai"], installCount: 3 }),
  skill({ name: "sql-assistant", mode: "auto", description: "Write SQL queries for postgres", tags: ["database"], installCount: 1 }),
  skill({ name: "claude-helper", mode: "auto", description: "Helps claude models", tags: ["claude"] }),
  skill({ name: "alpha", mode: "auto", description: "search pages web", tags: [] }),
  skill({ name: "beta", mode: "auto", description: "search pages web", tags: [], installCount: 9 }),
  skill({ name: "gamma", mode: "auto", description: "search pages web", tags: [] }),
  skill({ name: "delta", mode: "auto", description: "search pages web", tags: [] }),
  skill({ name: "epsilon", mode: "auto", description: "search pages web", tags: [] }),
];

const optionCases = [
  { provider: "openai", apiKeyId: "key-a" },
  { provider: "anthropic", apiKeyId: "key-a", existingTools: [{ name: "Bash", description: "", input_schema: {} }, { name: "lint@1.0.0", input_schema: {} }] },
  { provider: "google", apiKeyId: "key-a", model: "gemini-2.5" },
  { provider: "other", apiKeyId: "key-a", existingTools: [{ type: "function", function: { name: "read_file" } }] },
  { provider: "openai", apiKeyId: "key-a", messages: [{ role: "user", content: "please search the web for pages about postgres SQL queries" }] },
  { provider: "anthropic", apiKeyId: "key-a", model: "claude-sonnet", messages: [{ role: "user", content: [{ type: "text", text: "Use webSearch to search" }, "and SQL"] }] },
  { provider: "openai", apiKeyId: "key-a", backgroundReason: "database search", messages: [{ role: "user", content: "hi" }] },
  { provider: "openai", apiKeyId: "key-a", sourceFormat: "openai", targetFormat: "claude", messages: [{ role: "user", content: "search web pages" }] },
];

const inject = [];
for (const skills of [fixture, autoFixture, []]) {
  for (const options of optionCases) {
    // The legacy repair mutates nested schema objects of the cached skills,
    // so each case records and runs on its own copy.
    const recorded = clean(skills);
    injection.registryState.skills = clean(skills);
    inject.push([recorded, options, clean(injection.injectSkillsWithMetadata(options))]);
  }
}

const sortCases = [
  [{ name: "b" }, { name: "a" }, { name: "C" }],
  [{ type: "function", function: { name: "web_search" } }, { type: "function", function: { name: "web-fetch" } }, { type: "function", function: { name: "Web" } }, { type: "function", function: { name: "web" } }],
  [{ name: "mcp__server__tool" }, { name: "Bash" }, { name: "bash" }, { name: "lint@1.0.0" }, { name: "omr_skill_x" }, { name: "Read" }, { name: "read2" }, { name: "read10" }],
  [{ name: "x" }, {}, { function: { name: "a" } }, "str", { name: 5 }],
].map((tools) => [tools, clean(chatCore.sortToolsByName(tools))]);

const formats = ["openai", "openai-responses", "claude", "gemini", "antigravity"].map((format) => [
  format,
  chatCore.getSkillsProviderForFormat(format),
]);

process.stdout.write(JSON.stringify({ encode, decodeOnly, inject, sort: sortCases, formats }));
