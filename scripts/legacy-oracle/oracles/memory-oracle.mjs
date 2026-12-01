// Memory (src/lib/memory/{settings,extraction,injection}.ts, retrieval/scoring.ts,
// open-sse/handlers/chatCore/{memoryExtraction,memorySkillsInjection}.ts and the
// cache_control detection of open-sse/services/compression/cachingAware.ts), pinned for
// rust/red-routerd/src/memory.rs.
//
// The modules import the db layer, the logger and the store, so each one is
// transpiled from source with its imports replaced by stubs.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(join(here, "..", "legacy-deps", "package.json"));
const ts = require("typescript");
const root = process.argv[2];

const STUBS = `
const logger = () => ({ info() {}, debug() {}, warn() {}, error() {} });
const createMemory = async () => ({});
const getSettings = async () => ({});
const MemoryType = { FACTUAL: "factual", EPISODIC: "episodic", PROCEDURAL: "procedural", SEMANTIC: "semantic" };
const isAnthropicCompatibleProvider = (id) => typeof id === "string" && id.startsWith("anthropic-compatible-");
const isClaudeCodeCompatibleProvider = (id) => typeof id === "string" && id.startsWith("anthropic-compatible-cc-");
const MEMORY_EXTRACTION_TEXT_LIMIT = 64 * 1024;
const capMemoryExtractionText = (value) => value.length <= MEMORY_EXTRACTION_TEXT_LIMIT ? value : value.slice(-MEMORY_EXTRACTION_TEXT_LIMIT);
`;

function load(relative, extra = "") {
  let source = readFileSync(join(root, relative), "utf8").replace(/\r\n/g, "\n");
  // Drop every import statement (single or multi-line).
  source = source.replace(/^import[\s\S]*?;\n/gm, "");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  new Function("exports", "process", `${STUBS}\n${js}\n${extra}`)(exports, { env: {} });
  return exports;
}

const settings = load("src/lib/memory/settings.ts");
const extraction = load(
  "src/lib/memory/extraction.ts",
  "exports.PATTERNS = [PREFERENCE_PATTERNS, DECISION_PATTERNS, PATTERN_PATTERNS].map((list) => list.map((p) => [p.source, p.flags]));"
);
const injection = load("src/lib/memory/injection.ts");
const scoring = load("src/lib/memory/retrieval/scoring.ts");
const requestText = load("open-sse/handlers/chatCore/memoryExtraction.ts");
const caching = load(
  "open-sse/services/compression/cachingAware.ts",
  "exports.hasCacheControl = hasCacheControl;"
);

// The last user query of injectMemoryAndSkills (an inline closure).
const skills = readFileSync(join(root, "open-sse/handlers/chatCore/memorySkillsInjection.ts"), "utf8").replace(/\r\n/g, "\n");
const start = skills.indexOf("const lastUserQuery = ((): string => {");
const end = skills.indexOf("})();", start);
const closure = ts.transpileModule(`const f = (body) => ${skills.slice(start + "const lastUserQuery = ".length, end + 3)};`, {
  compilerOptions: { target: ts.ScriptTarget.ES2022 },
}).outputText;
const lastUserQuery = new Function(`${closure}\nreturn f;`)();

const clean = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));

const settingsCases = [
  {},
  { memoryEnabled: true },
  { memoryEnabled: "true", memoryMaxTokens: 2500.6, memoryRetentionDays: 0, memoryStrategy: "recent" },
  { memoryEnabled: true, memoryMaxTokens: 99999, memoryRetentionDays: 400, memoryStrategy: "semantic", skillsEnabled: false },
  { memoryMaxTokens: -5, memoryRetentionDays: 7.4, memoryStrategy: "fuzzy" },
  { memoryMaxTokens: "300", memoryRetentionDays: null, memoryStrategy: null },
  { memoryMaxTokens: 0, memoryEnabled: true },
  { memoryMaxTokens: 1.5, memoryRetentionDays: 1.5 },
  { memoryMaxTokens: 2.5, memoryRetentionDays: 364.5 },
].map((raw) => [raw, clean(settings.normalizeMemorySettings(raw))]);

const plans = [];
for (const raw of [{ memoryEnabled: true }, { memoryEnabled: true, memoryStrategy: "recent" }, { memoryEnabled: true, memoryStrategy: "semantic", memoryMaxTokens: 10 }, { memoryEnabled: false }, { memoryEnabled: true, memoryMaxTokens: 0 }]) {
  for (const query of [undefined, "", "  where do I live  "]) {
    const normalized = settings.normalizeMemorySettings(raw);
    plans.push([raw, query ?? null, clean(settings.toMemoryRetrievalConfig(normalized, { query }))]);
  }
}

const longRun = "a".repeat(600);
const longWords = Array.from({ length: 120 }, (_, i) => `word${i}`).join(" ");
const longSentence = `${"x".repeat(470)}. then more words follow here and on and on until the end of this run`;
const texts = [
  "",
  "I prefer dark mode. I really like TypeScript, and I love pizza",
  "I don't like meetings\nI do not like cold coffee. I hate spam; I dislike noise",
  "My favorite is green tea. My favourite are the mountains",
  "I'll use Postgres. I will use Redis! I chose Rust, I have decided to ship. I decided against it",
  "I'm going to use Vite. I'm going with Bun. I selected plan B. I picked blue. I went with the flow",
  "I usually wake early. I always test. I never skip. I typically read. I tend to overthink. I often code. I frequently travel",
  "i PREFER lowercase subjects. ILIKE nothing. I prefer ab",
  "I prefer   lots\tof   space   here",
  "I like x. I like x. I like X",
  `I prefer ${longRun}`,
  `I prefer ${longWords}`,
  `I like ${longSentence}`,
  "I prefer café crème and naïve résumés",
  "I like İstanbul and Ünïcode ✓ things",
  "Hello world, nothing to see",
  "I prefer the 2024 model, but I like the 2025 one",
  "Bonjour. I enjoy hiking. I love you",
  "I like   ",
  "I prefer nbsp spaces and separators",
];
const facts = texts.map((text) => [text, clean(extraction.extractFactsFromText(text))]);
// Inputs over the extraction cap keep their tail.
const capped = [
  "I prefer the beginning. " + "z ".repeat(40000) + "I like the end",
  "I prefer the beginning. " + "y".repeat(70000) + " I like the end",
].map((text) => [text.length, clean(extraction.extractFactsFromText(text))]);

const memory = (content, key, metadata) => ({ content, key, metadata });
const scoreCases = [
  [memory("I prefer dark mode", "preference:dark_mode", {}), "dark mode"],
  [memory("I prefer dark mode", "preference:dark_mode", {}), "DARK"],
  [memory("dark dark dark", "", {}), "dark"],
  [memory("nothing", "key", { category: "preference" }), "preference"],
  [memory("tea and coffee", "drinks", { source: "llm_response" }), "  coffee   tea  "],
  [memory("abc", "abc", {}), "abc"],
  [memory("aaa", "x", {}), "aa"],
  [memory("unrelated", "x", {}), "zzz"],
  [memory("x", "x", {}), "   "],
  [memory("Café Crème", "k", {}), "café"],
  [memory("I like rust", "preference:rust", { category: "preference", extractedAt: "2026-01-01T00:00:00.000Z" }), "rust preference"],
].map(([m, q]) => [m, q, scoring.getRelevanceScore(m, q)]);
const tokens = ["", "a", "abcd", "abcde", "😀", "x".repeat(4001)].map((t) => [t.length > 40 ? { repeat: t.length } : t, scoring.estimateTokens(t)]);

const mem = (content) => ({ content });
const injections = [];
const requests = [
  { model: "m", messages: [{ role: "user", content: "hi" }] },
  { model: "m", messages: [{ role: "system", content: "be nice" }, { role: "user", content: "a" }, { role: "assistant", content: "b" }, { role: "user", content: "c" }] },
  { model: "m", system: "top", messages: [{ role: "user", content: "a" }, { role: "assistant", content: "b" }, { role: "user", content: "c" }] },
  { model: "m", system: [{ type: "text", text: "top", cache_control: { type: "ephemeral" } }], messages: [{ role: "user", content: "a" }] },
  { model: "m", messages: [{ role: "user", content: "a" }, { role: "assistant", content: [{ type: "text", text: "t" }, { type: "web_search_tool_result", content: [] }] }, { role: "user", content: "c" }] },
  { model: "m", messages: [{ role: "assistant", content: "only assistant" }] },
  { model: "m", messages: [] },
];
const providers = [null, "openai", "glm", "o1-mini", "xiaomi-mimo", "claude", "anthropic", "anthropic-compatible-x", "anthropic-compatible-cc-y", "TokenRouter"];
const memorySets = [[mem("likes tea"), mem("  lives in Lisbon  ")], [mem("   "), mem("")], [mem("one")]];
for (const request of requests) {
  for (const provider of providers) {
    for (const cacheSafe of [false, true]) {
      for (const set of memorySets) {
        if (set !== memorySets[0] && (provider !== null || cacheSafe)) continue;
        const out = injection.injectMemory(structuredClone(request), set, provider, { cacheSafe });
        injections.push([request, set.map((m) => m.content), provider, cacheSafe, clean(out)]);
      }
    }
  }
}
const shouldInject = [
  [{ messages: [{ role: "user", content: "x" }] }, true],
  [{ messages: [] }, true],
  [{ input: [{ role: "user", content: "x" }] }, true],
  [{ messages: [{ role: "user", content: "x" }] }, false],
].map(([body, enabled]) => [body, enabled, injection.shouldInjectMemory(body, { enabled })]);

const cacheBodies = [
  {},
  { messages: [{ role: "user", content: "x" }] },
  { messages: [{ role: "user", content: [{ type: "text", text: "x", cache_control: { type: "ephemeral" } }] }] },
  { system: [{ type: "text", text: "s", cache_control: { type: "ephemeral" } }] },
  { tools: [{ name: "t", cache_control: { type: "ephemeral" } }] },
  { input: [{ content: { cache_control: { type: "ephemeral" } } }] },
  { contents: [{ parts: [] }], request: { contents: [{ cache_control: {} }] } },
  { cache_control: null, messages: [{ cache_control: null }] },
  { content: [{ content: [{ cache_control: 1 }] }] },
  { messages: [[{ cache_control: "x" }]] },
].map((body) => [body, caching.hasCacheControl(body)]);

const requestBodies = [
  {},
  { messages: [{ role: "user", content: "  hello there  " }] },
  { messages: [{ role: "user", content: "first" }, { role: "assistant", content: "x" }, { role: "user", content: "   " }] },
  { messages: [{ role: "user", content: [{ type: "text", text: " a " }, { type: "image_url", image_url: {} }, { type: "input_text", text: "b" }, { text: "c" }] }] },
  { messages: [{ role: "system", content: "s" }] },
  { input: [{ role: "user", content: "resp user" }, { type: "function_call_output", output: "x" }] },
  { input: [{ type: "message", role: "user", content: [{ type: "input_text", text: "parts" }] }] },
  { input: [{ role: "assistant", content: "no" }, { type: "reasoning", content: "r" }] },
  { input: [{ content: 5 }, { role: "user", content: "" }] },
  { input: "plain" },
  { messages: [{ role: "user", content: "" }], input: [{ role: "user", content: "fallback" }] },
].map((body) => [body, requestText.extractMemoryTextFromRequestBody(body), lastUserQuery(body)]);
const queryOnly = [
  { messages: [{ role: "user", content: [{ type: "text", text: "x" }, "plain", { type: "output_text", text: "o" }, { input_text: "it" }, { type: "image", text: "no" }] }] },
  { messages: [{ text: "no role text" }, { role: "assistant", content: "a" }] },
  { input: [{ type: "function_call", content: "skip" }, { type: "custom", content: "kept" }] },
  { input: [{ role: "user", text: "text field" }] },
  { messages: [{ role: "user", content: [] }], input: [{ role: "user", content: [{ type: "text", text: "  " }] }] },
].map((body) => [body, lastUserQuery(body)]);
const responses = [
  null,
  { choices: [{ message: { content: "  openai answer " } }] },
  { choices: [{ message: { content: null } }], output_text: "resp" },
  { content: [{ type: "text", text: " a " }, { type: "tool_use" }, { type: "text", text: "b" }, { type: "text", text: "  " }] },
  { content: [{ type: "tool_use" }], output_text: "  out  " },
  { content: "string content" },
].map((response) => [response, requestText.extractMemoryTextFromResponse(response)]);

writeFileSync(
  process.argv[3],
  JSON.stringify({ patterns: extraction.PATTERNS, settings: settingsCases, plans, facts, capped, scores: scoreCases, tokens, injections, should_inject: shouldInject, cache_bodies: cacheBodies, request_texts: requestBodies, queries: queryOnly, responses }) + "\n"
);
console.log("ok", injections.length);
