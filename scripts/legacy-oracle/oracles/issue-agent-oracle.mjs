// Issue Agent (src/lib/issueAgent: the recorded triage run, the GitHub
// export normalizer and the chat completion request of a non-dry run) and
// the request schemas of /api/issue-agent/runs and /api/v1/issues/report,
// pinned for rust/red-routerd/src/issue_agent.rs.
//
// The schemas live in Next.js route files; they are restated here verbatim
// so the Zod messages are the legacy ones.
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];

const { createRecordedTriageRun } = await import(`${root}src/lib/issueAgent/recordedTriage.ts`);
const { normalizeGitHubIssueExport } = await import(`${root}src/lib/issueAgent/githubExport.ts`);
const { executeRecordedTriageChatCompletion } = await import(`${root}src/lib/issueAgent/execution.ts`);
// src/shared/validation/helpers.ts validateBody (that module imports next).
const validateBody = (schema, body) => {
  const result = schema.safeParse(body);
  if (result.success) return { success: true, data: result.data };
  return {
    success: false,
    error: {
      message: "Invalid request",
      details: result.error.issues.map((e) => ({
        field: e.path.join("."),
        message: e.message,
        ...("keys" in e && e.keys ? { keys: e.keys } : {}),
      })),
    },
  };
};
const { z } = await import("zod");

const capture = (run) => {
  try {
    return { value: JSON.parse(JSON.stringify(run())) };
  } catch (error) {
    return { error: String(error.message) };
  }
};

const longText = `${"word ".repeat(120)}end`;
const triageInputs = [
  { issueUrl: "https://github.com/acme/demo/issues/12" },
  { issueUrl: " https://github.com/acme/demo/pull/7/files?x=1#y ", dryRun: false },
  { issueUrl: "https://user:token@github.com/Acme/Demo/issues/3", dryRun: true },
  { issueUrl: "https://GITHUB.com/a/b/issues/1" },
  { issueUrl: "http://github.com/a/b/issues/1" },
  { issueUrl: "https://github.com/a/b/discussions/1" },
  { issueUrl: "https://github.com/a/b/issues/x" },
  { issueUrl: "" },
  {},
  { issueUrl: 5 },
  {
    issueUrl: "https://github.com/acme/demo/issues/12",
    recordedContext: {
      title: "  Login is   broken after upgrade ",
      body: `Steps:\n\n1. sign in\n2. see error ${longText}`,
      comments: [
        { author: "alice", body: "Same here, regression since 3.1", isBot: false },
        { author: "ci[bot]", body: "Build failed", isBot: true },
        { body: "  " },
        { author: "bob", body: "api_key=fixture0123456789 leaked" },
      ],
    },
  },
  { issueUrl: "https://github.com/acme/demo/issues/1", recordedContext: { title: "Please review my PR" } },
  { issueUrl: "https://github.com/acme/demo/issues/2", recordedContext: { body: "How do I configure this?" } },
  { issueUrl: "https://github.com/acme/demo/issues/3", recordedContext: { title: "Roadmap", comments: "x" } },
  { issueUrl: "https://github.com/acme/demo/issues/4", recordedContext: { title: 5, body: null } },
  {
    issueUrl: "https://github.com/acme/demo/issues/5",
    recordedContext: { comments: Array.from({ length: 60 }, (_, i) => ({ body: `c${i}`, isBot: i % 3 === 0 })) },
  },
  { issueUrl: "https://github.com/acme/demo/issues/6", recordedContext: { title: "Fixing prefix bugs", body: "prefixed" } },
  { issueUrl: "https://github.com/acme/demo/issues/7", recordedContext: { body: "Authorization: Bearer fixture-bearer-0123456789" } },
];
const triage = triageInputs.map((input) => ({ input, output: capture(() => createRecordedTriageRun(input)) }));

const exportInputs = [
  { html_url: "https://github.com/a/b/issues/1", title: "T", body: "B", comments: [{ user: { login: "u", type: "User" }, body: "hi" }] },
  { issue: { url: "https://api.github.com/repos/a/b/issues/2", title: " ", body: "" }, comments: [{ user_login: "dependabot[bot]", body: "bump" }] },
  { pull_request: { html_url: "https://github.com/a/b/pull/3", comments: [{ author: "x", isBot: true }] } },
  { pr: { html_url: "https://github.com/a/b/pull/4" }, html_url: "https://ignored" },
  { url: "https://github.com/a/b/issues/5", comments: [{ user: { login: "bot", type: "Bot" }, body: 5 }, null, "text"] },
  { comments: Array.from({ length: 105 }, (_, i) => ({ body: `${i}` })), html_url: "https://github.com/a/b/issues/6" },
  {},
  null,
  { issue: "x", html_url: "https://github.com/a/b/issues/7" },
];
const exports = exportInputs.map((input) => ({ input, output: capture(() => normalizeGitHubIssueExport(input)) }));

const run = createRecordedTriageRun(triageInputs[10]);
const executionInputs = [
  { env: {}, input: {} },
  { env: { OMNIROUTE_ISSUE_AGENT_MODEL: " gpt-4o ", OMNIROUTE_ISSUE_AGENT_PROVIDER: "openai", OMNIROUTE_ISSUE_AGENT_ROUTING_POLICY: "fast", OMNIROUTE_ISSUE_AGENT_TIMEOUT_MS: "500000" }, input: {} },
  { env: { OMNIROUTE_ISSUE_AGENT_PROVIDER: "openai" }, input: { model: "anthropic/claude" } },
  { env: { OMNIROUTE_ISSUE_AGENT_MODEL: "x" }, input: { model: " ", provider: "p", routingPolicy: " ", timeoutMs: 1500.7 } },
  { env: { OMNIROUTE_ISSUE_AGENT_TIMEOUT_MS: "-1" }, input: {} },
  { env: { OMNIROUTE_ISSUE_AGENT_TIMEOUT_MS: "abc" }, input: { timeoutMs: 0 } },
];
const ENV_KEYS = ["OMNIROUTE_ISSUE_AGENT_MODEL", "OMNIROUTE_ISSUE_AGENT_PROVIDER", "OMNIROUTE_ISSUE_AGENT_ROUTING_POLICY", "OMNIROUTE_ISSUE_AGENT_TIMEOUT_MS"];
const execution = [];
const realSetTimeout = globalThis.setTimeout;
for (const testCase of executionInputs) {
  for (const key of ENV_KEYS) delete process.env[key];
  Object.assign(process.env, testCase.env);
  let timeoutMs = null;
  globalThis.setTimeout = (fn, ms) => {
    timeoutMs = ms;
    return realSetTimeout(() => {}, 0);
  };
  let seen = null;
  await executeRecordedTriageChatCompletion({ run, ...testCase.input }, async (request) => {
    seen = { url: request.url, headers: Object.fromEntries(request.headers.entries()), body: await request.json() };
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  });
  globalThis.setTimeout = realSetTimeout;
  execution.push({ ...testCase, timeoutMs, request: seen });
}
for (const key of ENV_KEYS) delete process.env[key];

const runSchema = z.object({
  mode: z.string().optional(),
  issueUrl: z.string().optional(),
  dryRun: z.boolean().optional(),
  model: z.string().min(1).max(256).optional(),
  provider: z.string().min(1).max(128).optional(),
  routingPolicy: z.string().min(1).max(128).optional(),
  timeoutMs: z.number().int().min(1).max(120_000).optional(),
  recordedContext: z.unknown().optional(),
  githubExport: z.unknown().optional(),
});
const reportSchema = z.object({
  title: z.string().min(1).max(300),
  provider: z.string().max(80).optional(),
  accountId: z.string().max(120).optional(),
  requestId: z.string().max(200).optional(),
  errorCode: z.string().max(100).optional(),
  details: z.record(z.string(), z.unknown()).optional(),
  labels: z.array(z.string().max(50)).optional(),
});
const runBodies = [
  { mode: "recorded-triage" },
  { mode: 5, issueUrl: 1, dryRun: "no" },
  { model: "", provider: "p".repeat(129), routingPolicy: "" },
  { model: "m".repeat(257), timeoutMs: 1.5 },
  { timeoutMs: 0 },
  { timeoutMs: 120001 },
  { timeoutMs: "5" },
  [],
  null,
  { recordedContext: 5, githubExport: "x", extra: true },
];
const reportBodies = [
  { title: "Quota exceeded" },
  {},
  { title: "" },
  { title: "t".repeat(301), provider: "p".repeat(81) },
  { title: "t", accountId: 5, requestId: "r".repeat(201), errorCode: "e".repeat(101) },
  { title: "t", details: [], labels: ["ok", "l".repeat(51), 3] },
  { title: "t", labels: "x" },
  "text",
];
const validation = {
  runs: runBodies.map((input) => ({ input, output: validateBody(runSchema, input) })),
  reports: reportBodies.map((input) => ({ input, output: validateBody(reportSchema, input) })),
};

writeFileSync(out, `${JSON.stringify({ triage, exports, execution, validation }, null, 1)}\n`);
