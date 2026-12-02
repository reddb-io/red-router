// Legacy POST /v1/search shaping: the search registry (providers, request
// aliases, credential fallbacks, `selectProvider`), the route schema
// (`v1SearchSchema` with `formatValidationMessage`), the 9router model
// resolution, the cache key (`computeCacheKey`), and the query sanitizer,
// request builders and response normalizers of `open-sse/handlers/search.ts`
// for the first ported providers. The handler module imports the whole
// provider stack, so those functions are taken from its source and
// transpiled.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = process.argv[2];
const out = process.argv[3];
const registry = await import(`${root}/open-sse/config/searchRegistry.ts`);
const schemas = await import(`${root}/src/shared/validation/schemas/apiV1.ts`);
const compat = await import(`${root}/src/app/api/v1/search/nineRouterCompat.ts`);
const cache = await import(`${root}/open-sse/services/searchCache.ts`);

// Legacy validateBody + formatValidationMessage (helpers.ts imports next).
const validate = (body) => {
  const result = schemas.v1SearchSchema.safeParse(body);
  if (result.success) return { ok: true, data: result.data };
  const [first] = result.error.issues;
  const field = first.path.join(".");
  return { ok: false, message: field ? `${field}: ${first.message}` : first.message };
};
const bodies = [
  { query: "hello" },
  { query: "  spaced  ", max_results: "7", offset: "3" },
  { query: "x", provider: "x_search" },
  { query: "x", provider: "xquik" },
  { query: "x", provider: "anysearch_search", search_type: "news" },
  { query: "x", country: "br", language: "pt-BR", time_range: "week" },
  { query: "x", content: { full_page: true, max_characters: "500" } },
  { query: "x", filters: { include_domains: ["a.com"], exclude_domains: ["b.com"], safe_search: "strict" } },
  { query: "x", synthesis: { strategy: "auto", max_tokens: 10 } },
  { query: "x", provider_options: { baseUrl: "https://x" }, strict_filters: true, extra: 1 },
  { query: "x", model: "brave/search" },
  {},
  { query: "" },
  { query: "   " },
  { query: "q".repeat(501) },
  { query: 5 },
  { query: "x", provider: "" },
  { query: "x", model: "" },
  { query: "x", max_results: 0 },
  { query: "x", max_results: 101 },
  { query: "x", max_results: 2.5 },
  { query: "x", max_results: "abc" },
  { query: "x", search_type: "images" },
  { query: "x", offset: -1 },
  { query: "x", country: "BRA" },
  { query: "x", language: "p" },
  { query: "x", time_range: "decade" },
  { query: "x", content: { max_characters: 50 } },
  { query: "x", content: { format: "html" } },
  { query: "x", filters: { include_domains: "a.com" } },
  { query: "x", filters: { safe_search: "on" } },
  { query: "x", synthesis: { strategy: "magic" } },
  { query: "x", provider_options: [] },
  { query: "x", strict_filters: "yes" },
  { query: "x", max_results: null },
  [],
  null,
];
const schema = bodies.map((body) => ({ body, ...validate(body) }));

const models = [undefined, "search-combo", "brave", "brave/search", "brave-search", "jina/search", "nope", "nope/search", "x/search"];
const providers = [undefined, "brave", "brave-search", "serper", "exa-search"];
const resolution = [];
for (const model of models) {
  for (const provider of providers) {
    resolution.push({ model: model ?? null, provider: provider ?? null, out: compat.resolveNineRouterSearchModel(model, provider) });
  }
}

const selection = ["web", "news", "x", undefined].map((type) => ({
  search_type: type ?? null,
  out: registry.selectProvider(undefined, type)?.id ?? null,
}));

const cacheKeys = [
  ["Hello   World", "serper-search", "web", 5, undefined, undefined, undefined],
  ["ＨＥＬＬＯ world", "serper-search", "web", 5, "BR", "pt", { filters: { include_domains: ["a.com"] }, offset: 0, time_range: undefined, content: undefined, provider_options: undefined }],
  ["q", "brave-search", "news", 20, undefined, undefined, { filters: undefined, offset: 10, time_range: "week", content: { snippet: true, full_page: false, format: "text" }, provider_options: { a: 1 } }],
].map((args) => ({ args, out: cache.computeCacheKey(...args) }));

// ── Handler internals taken from source ──
const ts = (await import("typescript")).default;
const source = readFileSync(fileURLToPath(`${root}/open-sse/handlers/search.ts`), "utf8").replace(/\r\n/g, "\n");
const functionSource = (name) => {
  const start = source.search(new RegExp(`(export )?(async )?function ${name}\\(`));
  if (start < 0) throw new Error(`missing ${name}`);
  const end = source.indexOf("\n}\n", start);
  return source.slice(start, end + 2).replace(/^export /, "");
};
const constSource = (name) => {
  const start = source.indexOf(`const ${name} =`);
  if (start < 0) throw new Error(`missing ${name}`);
  return source.slice(start, source.indexOf(";\n", start) + 2);
};
const names = [
  "sanitizeQuery",
  "makeResult",
  "parseDomainFilter",
  "buildSerperRequest",
  "buildBraveRequest",
  "buildExaRequest",
  "buildTavilyRequest",
  "getProviderSettingString",
  "toSearchPageNumber",
  "buildNimbleRequest",
  "buildLinkupRequest",
  "buildSearchApiRequest",
  "buildYouComRequest",
  "normalizeNimbleResponse",
  "normalizeLinkupResponse",
  "normalizeSearchApiResponse",
  "normalizeYouComResponse",
  "normalizeSerperResponse",
  "normalizeBraveResponse",
  "normalizeExaResponse",
  "normalizeTavilyResponse",
];
const code = [constSource("CONTROL_CHAR_RE"), ...names.map(functionSource)].join("\n");
const transpiled = ts.transpileModule(code, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText;
// The base URL resolution without overrides, and the Nimble client header.
const prelude = `const resolveSearchBaseUrl = (config) => config.baseUrl.replace(/\\/+$/, "");\nconst NIMBLE_CLIENT_SOURCE_HEADER = "X-Client-Source";\nconst NIMBLE_CLIENT_SOURCE = "omniroute";\n`;
const internals = new Function(`${prelude}${transpiled}\nreturn { ${names.join(", ")} };`)();

const queries = ["  hello   world  ", "ｆｕｌｌ　width", "tab\there", "bad\u0001char", "   ", "  "].map((query) => ({
  query,
  out: internals.sanitizeQuery(query),
}));

const params = [
  { query: "q", searchType: "web", maxResults: 5, token: "key" },
  { query: "q", searchType: "news", maxResults: 3, token: "key", country: "BR", language: "pt", domainFilter: ["a.com", "-b.com"] },
  { query: "q", searchType: "web", maxResults: 10, country: "US" },
];
const RealDate = Date;
const fixedNow = "2026-12-01T00:00:00.000Z";
globalThis.Date = class extends RealDate {
  constructor(...args) {
    super(...(args.length ? args : [fixedNow]));
  }
  static now() {
    return new RealDate(fixedNow).getTime();
  }
};
const builders = [];
params.push(
  { query: "q", searchType: "news", maxResults: 10, token: "key", offset: 25, timeRange: "week", country: "br", language: "pt", domainFilter: ["a.com", "-b.com"], contentOptions: { full_page: true, format: "markdown" }, providerOptions: { depth: "deep" } },
  { query: "q", searchType: "web", maxResults: 4, token: "key", offset: 3, timeRange: "month", contentOptions: { full_page: true, format: "text" }, providerOptions: { depth: "nope" } },
  { query: "q", searchType: "web", maxResults: 200, token: "key", timeRange: "any" },
  { query: "q", searchType: "web", maxResults: 5, token: "key", timeRange: "year" },
  { query: "q", searchType: "web", maxResults: 5, token: "key", timeRange: "day" }
);
for (const [id, build] of [
  ["serper-search", internals.buildSerperRequest],
  ["brave-search", internals.buildBraveRequest],
  ["exa-search", internals.buildExaRequest],
  ["tavily-search", internals.buildTavilyRequest],
  ["nimble-search", internals.buildNimbleRequest],
  ["linkup-search", internals.buildLinkupRequest],
  ["searchapi-search", internals.buildSearchApiRequest],
  ["youcom-search", internals.buildYouComRequest],
]) {
  const config = registry.SEARCH_PROVIDERS[id];
  for (const param of params) {
    if (!param.token && id !== "serper-search" && id !== "brave-search" && id !== "exa-search" && id !== "tavily-search") continue;
    const { url, init } = build(config, param);
    builders.push({
      provider: id,
      params: param,
      url,
      method: init.method,
      headers: init.headers,
      body: init.body === undefined ? null : JSON.parse(init.body),
    });
  }
}

const samples = {
  "nimble-search": [
    ["web", { results: [{ title: "N", url: "https://www.nimble.com/a", description: "desc", content: "full content" }, { url: "u", content: "cccccccccc" }], total_results: 77 }],
    ["news", { results: [] }],
    ["web", null],
  ],
  "linkup-search": [
    ["web", { results: [{ name: "L", url: "https://linkup.so/x", content: "lc", type: "text", imageUrl: "img" }, { title: "T2", url: "u", snippet: "sn" }] }],
    ["web", { results: "nope" }],
  ],
  "searchapi-search": [
    ["web", { organic_results: [{ title: "S", link: "https://www.searchapi.io/s?q", snippet: "ss", date: "d", favicon: "f", source: "src", thumbnail: "th" }], search_information: { total_results: "1,000" } }],
    ["news", { top_stories: [{ title: "TS", link: "l", description: "dd", published_at: "p" }], search_information: { total_results: 12 } }],
    ["web", { search_information: { total_results: "34" } }],
  ],
  "youcom-search": [
    ["web", { results: { web: [{ title: "Y", url: "https://you.com/y", snippets: [3, "first"], description: "d", page_age: "pa", favicon_url: "fu", thumbnail_url: "tu", markdown: "md" }, { url: "u", description: "only", html: "<p>h</p>" }] } }],
    ["news", { results: { news: [{ title: "YN", url: "n" }] } }],
    ["web", { results: [] }],
  ],
  "serper-search": [
    ["web", { organic: [{ title: "T", link: "https://www.example.com/a?b=1", snippet: "S", date: "2d ago" }, { link: "http://x.org", description: "D" }, {}], searchParameters: { totalResults: 42 } }],
    ["news", { news: [{ title: "N", link: "https://news.example/n", snippet: "NS", date: "1h" }] }],
    ["web", { organic: "nope" }],
  ],
  "brave-search": [
    ["web", { web: { results: [{ title: "B", url: "https://www.brave.com/x", description: "BD", page_age: "2026-01-01", meta_url: { favicon: "https://f/i.png" } }, { age: "3d", favicon: "f2" }], totalCount: 9 } }],
    ["news", { results: [{ title: "BN", url: "https://n.brave/x", description: "d" }] }],
    ["news", { news: { results: [{ title: "BN2", url: "u" }] } }],
    ["web", {}],
  ],
  "exa-search": [
    ["web", { results: [{ title: "E", url: "https://exa.ai/r", text: "full text body", highlights: ["hl one", "hl two"], score: 1.7, publishedDate: "2026-01-02", author: "Ann", favicon: "fav", image: "img" }, { url: "u2", score: -1, summary: "sum" }] }],
    ["news", { results: [] }],
    ["web", { other: 1 }],
  ],
  "tavily-search": [
    ["web", { results: [{ title: "Tv", url: "https://www.tavily.com/p?q", content: "c", score: 0.4, published_date: "2026-02-02", raw_content: "raw" }, { url: "u" }], answer: "ans" }],
    ["news", { results: [{ title: "TN", url: "n", content: "nc", published_date: "d" }] }],
    ["web", { results: null }],
  ],
};
const normalizers = {
  "serper-search": internals.normalizeSerperResponse,
  "brave-search": internals.normalizeBraveResponse,
  "exa-search": internals.normalizeExaResponse,
  "tavily-search": internals.normalizeTavilyResponse,
  "nimble-search": internals.normalizeNimbleResponse,
  "linkup-search": internals.normalizeLinkupResponse,
  "searchapi-search": internals.normalizeSearchApiResponse,
  "youcom-search": internals.normalizeYouComResponse,
};
const normalized = [];
for (const [id, cases] of Object.entries(samples)) {
  for (const [searchType, data] of cases) {
    normalized.push({ provider: id, search_type: searchType, data, out: normalizers[id](data, "q", searchType) });
  }
}
globalThis.Date = RealDate;

writeFileSync(
  out,
  `${JSON.stringify(
    {
      providers: registry.SEARCH_PROVIDERS,
      aliases: registry.SEARCH_PROVIDER_ALIASES,
      credential_fallbacks: registry.SEARCH_CREDENTIAL_FALLBACKS,
      schema,
      resolution,
      selection,
      cache_keys: cacheKeys,
      queries,
      builders,
      normalized,
    },
    null,
    1
  )}\n`
);
console.log(`search: ${schema.length} bodies, ${builders.length} requests, ${normalized.length} answers`);
