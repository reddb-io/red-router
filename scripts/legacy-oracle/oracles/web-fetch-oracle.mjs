// Legacy POST /v1/web/fetch shaping: the route schema (`v1WebFetchSchema`),
// the 9router compatibility layer (`resolveWebFetchModel`,
// `toNineRouterWebFetchResponse`), `limitWebFetchContent`, and every provider
// executor reached through `handleWebFetch`, run against a stubbed `fetch` that
// records the outbound request and answers with a canned upstream response.
import { writeFileSync } from "node:fs";

const root = process.argv[2];
const out = process.argv[3];
const schemas = await import(`${root}/src/shared/validation/schemas/apiV1.ts`);
const webFetch = await import(`${root}/open-sse/handlers/webFetch.ts`);
const compat = await import(`${root}/src/app/api/v1/web/fetch/nineRouterCompat.ts`);

// ── Route schema: accept or refuse, and the defaults it fills in ──
const bodies = [
  { url: "https://example.com" },
  { url: "http://example.com/a?b=c", format: "html", depth: 2, max_characters: 10 },
  { url: "https://example.com", format: "text", include_metadata: true, wait_for_selector: "main" },
  { url: "https://example.com", provider: "jina" },
  { url: "https://example.com", provider: "firecrawl", model: "firecrawl/fetch" },
  { url: "ftp://example.com" },
  { url: "not a url" },
  { url: "https://example.com", format: "pdf" },
  { url: "https://example.com", depth: 3 },
  { url: "https://example.com", depth: 1.5 },
  { url: "https://example.com", max_characters: -1 },
  { url: "https://example.com", max_characters: 2.5 },
  { url: "https://example.com", provider: "brave" },
  { url: "https://example.com", model: "" },
  { url: "https://example.com", model: "x".repeat(129) },
  { url: "https://example.com", wait_for_selector: "s".repeat(257) },
  { url: "https://example.com", include_metadata: "yes" },
  { url: "https://example.com", extra: 1 },
  {},
  [],
  "https://example.com",
  null,
];
const schema = bodies.map((body) => {
  const result = schemas.v1WebFetchSchema.safeParse(body);
  return { body, ok: result.success, data: result.success ? result.data : null };
});

// ── 9router model resolution ──
const providers = [undefined, "firecrawl", "jina", "jina-reader", "exa", "tavily", "ollama", "context7"];
const models = [undefined, "fetch-combo", "firecrawl", "firecrawl/fetch", "jina/fetch", "exa", "tavily/fetch", "nope", "nope/fetch", "ollama-cloud/fetch"];
const headers = [null, "1", "0"];
const resolution = [];
for (const provider of providers) {
  for (const model of models) {
    for (const header of headers) {
      resolution.push({
        provider: provider ?? null,
        model: model ?? null,
        header,
        out: compat.resolveWebFetchModel(provider, model, header),
      });
    }
  }
}

const sample = (provider, content, metadata) => ({
  provider,
  url: "https://example.com/page",
  content,
  links: ["https://example.com/a"],
  metadata,
  screenshot_url: null,
});
const nineRouter = [
  ["exa-search", "text", { title: "T", description: "D" }],
  ["firecrawl", "markdown", null],
  ["tavily-search", "html", { title: null, description: null }],
  ["ollama-cloud", "markdown", { title: "Ollama" }],
  ["jina-reader", "links", { title: "J", description: null, truncated: true }],
].map(([provider, format, metadata]) => ({
  provider,
  format,
  metadata,
  out: compat.toNineRouterWebFetchResponse(sample(provider, "héllo wörld", metadata), format, 12, 7),
}));

const limits = [
  [0, "abcdef", { title: "t", description: null }],
  [3, "abcdef", { title: "t", description: null }],
  [3, "abcdef", null],
  [6, "abcdef", null],
  [4, "añb€cd", null],
].map(([max, content, metadata]) => ({
  max,
  content,
  metadata,
  out: webFetch.limitWebFetchContent(sample("firecrawl", content, metadata), max),
}));

// ── Executors against a recording fetch ──
let captured = null;
let answer = null;
globalThis.fetch = async (input, init = {}) => {
  const headerEntries = Object.entries(init.headers ?? {}).map(([name, value]) => [name, String(value)]);
  headerEntries.sort(([a], [b]) => a.localeCompare(b));
  captured = {
    url: String(input),
    method: init.method ?? "GET",
    headers: Object.fromEntries(headerEntries),
    body: init.body === undefined ? null : JSON.parse(init.body),
  };
  return new Response(answer.body, {
    status: answer.status,
    headers: { "content-type": answer.contentType },
  });
};

const json = (status, value) => ({ status, contentType: "application/json", body: JSON.stringify(value) });
const text = (status, value, contentType = "text/plain") => ({ status, contentType, body: value });
const key = { apiKey: "secret-key" };
const firecrawlData = {
  data: {
    markdown: "# Title",
    html: "<h1>Title</h1>",
    links: ["https://example.com/a", 7],
    screenshot: "https://shots.example/s.png",
    metadata: { title: "Example", description: 42 },
  },
};
const cases = [
  ["firecrawl", { format: "markdown" }, key, json(200, firecrawlData)],
  ["firecrawl", { format: "markdown", include_metadata: true, depth: 2, wait_for_selector: "main" }, key, json(200, firecrawlData)],
  ["firecrawl", { format: "html", include_metadata: true }, key, json(200, firecrawlData)],
  ["firecrawl", { format: "links" }, key, json(200, firecrawlData)],
  ["firecrawl", { format: "screenshot" }, key, json(200, firecrawlData)],
  ["firecrawl", { format: "markdown" }, key, json(200, { data: { content: "fallback content" } })],
  ["firecrawl", { format: "markdown" }, key, json(200, { data: null })],
  ["firecrawl", { format: "markdown" }, {}, json(200, firecrawlData)],
  ["firecrawl", { format: "markdown" }, { baseUrl: "http://127.0.0.1:3002/" }, json(200, firecrawlData)],
  ["firecrawl", { format: "markdown" }, { apiKey: "k", providerSpecificData: { baseUrl: " https://fc.internal/// " } }, json(200, firecrawlData)],
  ["firecrawl", { format: "markdown" }, key, text(429, "rate limited")],
  ["firecrawl", { format: "markdown" }, key, text(500, "")],
  ["firecrawl", { format: "markdown" }, key, text(402, "Payment required: sk-abcdefghijklmnopqrstuvwxyz0123456789")],
  ["jina-reader", { format: "markdown" }, key, json(200, { data: { content: "jina body", title: "JT", description: "JD", links: ["l1"] } })],
  ["jina-reader", { format: "markdown", include_metadata: true }, key, json(200, { data: { text: "jina text", title: "JT" } })],
  ["jina-reader", { format: "links" }, key, json(200, { data: { content: "c", links: ["l1", 2] } })],
  ["jina-reader", { format: "html" }, key, text(200, "<p>plain</p>", "text/html")],
  ["jina-reader", { format: "screenshot" }, key, text(200, "shot", "text/plain")],
  ["jina-reader", { format: "markdown" }, {}, text(200, "x")],
  ["jina-reader", { format: "markdown" }, key, text(403, "forbidden")],
  ["tavily-search", { format: "markdown" }, key, json(200, { results: [{ raw_content: "raw", content: "c", links: ["a"], title: "TT" }] })],
  ["tavily-search", { format: "html", include_metadata: true }, key, json(200, { results: [{ content: "only content", title: "TT" }] })],
  ["tavily-search", { format: "markdown", include_metadata: true }, key, json(200, { results: [] })],
  ["tavily-search", { format: "markdown" }, key, json(200, {})],
  ["tavily-search", { format: "markdown" }, {}, json(200, {})],
  ["tavily-search", { format: "markdown" }, key, text(432, "quota")],
  ["tinyfish", { format: "markdown", include_metadata: true }, key, json(200, { results: [{ text: "tf text", title: "TF", description: "TD" }] })],
  ["tinyfish", { format: "html" }, key, json(200, { results: [{ title: "TF" }] })],
  ["tinyfish", { format: "links" }, key, json(200, { results: [], errors: [{ message: "blocked by robots" }] })],
  ["tinyfish", { format: "markdown" }, key, json(200, { errors: [{ error: "dns failure" }] })],
  ["tinyfish", { format: "markdown" }, key, json(200, {})],
  ["tinyfish", { format: "markdown" }, {}, json(200, {})],
  ["tinyfish", { format: "markdown" }, key, text(403, "quota exhausted")],
  ["anysearch-search", { format: "markdown", include_metadata: true }, key, json(200, { code: 0, data: { content: "any", title: "AT" } })],
  ["anysearch-search", { format: "markdown" }, {}, json(200, { content: "flat", title: "AT" })],
  ["anysearch-search", { format: "markdown" }, key, json(200, { code: 7, error_code: "QUOTA_EXCEEDED" })],
  ["anysearch-search", { format: "markdown" }, key, json(200, { code: 9, message: "bad url" })],
  ["anysearch-search", { format: "markdown" }, key, json(200, { code: 3 })],
  ["anysearch-search", { format: "markdown" }, key, json(200, { code: "5", data: [1] })],
  ["anysearch-search", { format: "markdown" }, key, text(500, "boom")],
  ["nimble-search", { format: "markdown" }, key, json(200, { status: "success", data: { markdown: "nm", links: ["a", 3] } })],
  ["nimble-search", { format: "markdown", include_metadata: true }, key, json(200, { data: { markdown: "nm", html: "<html><title> Nimble Page </title><meta name=\"description\" content=\"A desc\"></html>" } })],
  ["nimble-search", { format: "html", include_metadata: true }, key, json(200, { data: { html: "<meta name='description' content='single'>" } })],
  ["nimble-search", { format: "links" }, key, json(200, { data: { links: ["x"] } })],
  ["nimble-search", { format: "screenshot" }, key, json(200, { data: { screenshot: "iVBOR" } })],
  ["nimble-search", { format: "screenshot" }, key, json(200, { data: { screenshot: "data:image/jpeg;base64,abc" } })],
  ["nimble-search", { format: "screenshot" }, key, json(200, { data: { links: [] } })],
  ["nimble-search", { format: "markdown" }, key, json(200, { status: "failed", data: { markdown: "x" } })],
  ["nimble-search", { format: "markdown" }, key, json(200, { status_code: 404, data: { markdown: "x" } })],
  ["nimble-search", { format: "markdown" }, key, json(200, { data: { html: "x" } })],
  ["nimble-search", { format: "markdown" }, {}, json(200, {})],
  ["nimble-search", { format: "markdown" }, key, text(401, "bad key")],
  ["exa-search", { format: "markdown", include_metadata: true }, key, json(200, { results: [{ text: "exa text", title: "ET" }] })],
  ["exa-search", { format: "markdown", include_metadata: true }, key, json(200, { results: [{ text: "exa text", title: "" }] })],
  ["exa-search", { format: "markdown" }, key, json(200, { results: [] })],
  ["exa-search", { format: "markdown" }, key, json(200, { results: [{ title: "no text" }] })],
  ["exa-search", { format: "markdown" }, key, text(200, "not json", "application/json")],
  ["exa-search", { format: "html" }, key, json(200, {})],
  ["exa-search", { format: "markdown" }, {}, json(200, {})],
  ["exa-search", { format: "markdown" }, key, text(429, "slow down")],
  ["ollama-cloud", { format: "markdown", include_metadata: true }, key, json(200, { content: "ollama", title: "OT", links: ["a"] })],
  ["ollama-cloud", { format: "markdown", include_metadata: true }, key, json(200, { content: "ollama", title: null })],
  ["ollama-cloud", { format: "markdown" }, key, json(200, { content: "o", links: [1] })],
  ["ollama-cloud", { format: "markdown" }, key, json(200, { title: "missing content" })],
  ["ollama-cloud", { format: "links" }, key, json(200, {})],
  ["ollama-cloud", { format: "markdown" }, {}, json(200, {})],
  ["ollama-cloud", { format: "markdown" }, key, text(500, "down")],
];
const executors = [];
for (const [provider, request, credentials, upstream] of cases) {
  captured = null;
  answer = upstream;
  const result = await webFetch.handleWebFetch(
    { url: "https://example.com/page", ...request },
    credentials,
    provider
  );
  executors.push({ provider, request, credentials, upstream, sent: captured, result });
}
// An executor URL check runs before any request.
for (const provider of ["exa-search", "ollama-cloud"]) {
  captured = null;
  answer = json(200, {});
  const result = await webFetch.handleWebFetch({ url: "mailto:a@example.com", format: "markdown" }, key, provider);
  executors.push({ provider, request: { url: "mailto:a@example.com", format: "markdown" }, credentials: key, upstream: null, sent: captured, result });
}

writeFileSync(
  out,
  `${JSON.stringify(
    {
      providers: webFetch.WEB_FETCH_PROVIDERS,
      explicit_only: [...webFetch.EXPLICIT_ONLY_WEB_FETCH_PROVIDERS],
      schema,
      resolution,
      nine_router: nineRouter,
      limits,
      executors,
    },
    null,
    1
  )}\n`
);
console.log(`web-fetch: ${schema.length} bodies, ${resolution.length} resolutions, ${executors.length} executor cases`);
