// Cloud agents (src/lib/cloudAgent: the Jules, Devin, Codex Cloud and Cursor
// Cloud adapters, the shared status matcher, the task and credential schemas
// and the key mask), pinned for rust/red-routerd/src/cloud_agents.rs.
//
// The adapters run against a stubbed fetch and a fixed clock; generated ids
// (`task_`/`act_` with random suffixes, random UUIDs) are replaced by
// placeholders.
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];

const FIXED = Date.parse("2026-03-04T05:06:07.890Z");
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(FIXED);
    else super(...args);
  }
  static now() {
    return FIXED;
  }
};

const { JulesAgent, DevinAgent, CodexCloudAgent, CursorCloudAgent } = await import(`${root}src/lib/cloudAgent/registry.ts`);
const types = await import(`${root}src/lib/cloudAgent/types.ts`);
const { maskApiKey } = await import(`${root}src/lib/cloudAgent/credentials.ts`);

const agents = {
  jules: new JulesAgent(),
  devin: new DevinAgent(),
  "codex-cloud": new CodexCloudAgent(),
  "cursor-cloud": new CursorCloudAgent(),
};

const scrub = (value) =>
  JSON.parse(
    JSON.stringify(value ?? null)
      .replace(/task_\d+_[0-9a-f]{16}/g, "TASK_ID")
      .replace(/act_\d+_[0-9a-f]{16}/g, "ACT_ID")
      .replace(/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}/g, "UUID")
  );

let seen = [];
let answers = () => ({ status: 200, body: {} });
globalThis.fetch = async (url, init = {}) => {
  seen.push([String(url), init.method ?? "GET", init.headers ?? {}, init.body === undefined ? null : JSON.parse(init.body)]);
  const answer = answers(String(url));
  return new Response(typeof answer.body === "string" ? answer.body : JSON.stringify(answer.body), { status: answer.status ?? 200 });
};

async function capture(run) {
  seen = [];
  try {
    return { value: scrub(await run()), requests: seen };
  } catch (error) {
    return { error: String(error.message), requests: seen };
  }
}

const creds = { apiKey: "key-1" };
const cursorCreds = { apiKey: "key-2", baseUrl: "https://cursor.example/v9/" };

// ---- Status matcher ----
const statuses = ["", "COMPLETED", "done", "Failed", "error", "cancelled", "canceled", "running", "ACTIVE", "executing", "pending", "queued", "waiting", "awaiting_approval", "plan", "blocked", "completed_with_error", "errorless"];
const mapStatus = statuses.map((s) => [s, agents.devin.mapStatus(s)]);

// ---- Creation ----
const sources = [
  { repoName: "demo", repoUrl: "https://github.com/acme/demo.git", branch: "dev" },
  { repoName: " named ", repoUrl: "github.com/acme/other" },
  { repoName: "plain", repoUrl: "not a url" },
  { repoName: "", repoUrl: "https://gitlab.example/group/sub/proj" },
  { repoName: "x", repoUrl: "https://github.com/only" },
];
const optionSets = [{}, { autoCreatePr: true, planApprovalRequired: true, environment: { NODE_ENV: "test" } }];
const createAnswers = {
  jules: [{ body: { id: "s-1" } }, { body: { name: "sessions/s-2" } }, { body: {} }, { status: 403, body: "denied" }],
  devin: [{ body: { id: "d-1", status: "running" } }, { body: { id: "d-2" } }, { status: 500, body: "boom" }],
  "codex-cloud": [{ body: { id: "c-1", status: "in_progress" } }, { body: { id: "c-2" } }, { status: 401, body: "no" }],
  "cursor-cloud": [{ body: { id: "u-1", status: "CREATING" } }, { body: { id: "u-2", status: "Finished" } }, { body: { id: "u-3" } }, { status: 429, body: "slow" }],
};
const creates = [];
for (const [provider, list] of Object.entries(createAnswers)) {
  for (const [i, answer] of list.entries()) {
    answers = () => answer;
    const source = sources[i % sources.length];
    const options = optionSets[i % 2];
    const credentials = provider === "cursor-cloud" && i % 2 ? cursorCreds : creds;
    creates.push([provider, source, options, credentials, answer, await capture(() => agents[provider].createTask({ prompt: "do it", source, options }, credentials))]);
  }
}
// Jules repository parsing across every source.
for (const source of sources) {
  answers = () => ({ body: { id: "s" } });
  creates.push(["jules", source, {}, creds, { body: { id: "s" } }, await capture(() => agents.jules.createTask({ prompt: "p", source, options: {} }, creds))]);
}

// ---- Status ----
const julesSessions = [
  [{ state: "RUNNING" }, { activities: [{ id: "a1", createTime: "2026-01-01T00:00:00Z", progressUpdated: { title: "Step", description: "Doing" } }] }],
  [{ state: "x" }, { activities: [{ planGenerated: { plan: { steps: [{ title: "One" }, { nope: 1 }, { title: "Two" }] } } }] }],
  [{}, { activities: [{ planGenerated: {} }, { planApproved: {} }, { progressUpdated: { description: "only" } }] }],
  [{ outputs: [{ other: 1 }, { pullRequest: { url: "https://pr/1", title: "T", description: "D" } }] }, { activities: [] }],
  [{ error: { message: " broken " } }, { activities: [{ sessionCompleted: {} }] }],
  [{ error: "  " , state: "Cancelled"}, {}],
  [{ state: "QUEUED" }, { activities: "bad" }],
  [{ state: "done" }, null],
  [{ error: "bad things" }, { activities: [] }],
  [{ state: "pending" }, { activities: [{ id: "z", progressUpdated: {} }] }],
];
const julesStatus = [];
for (const [session, activities] of julesSessions) {
  answers = (url) => (url.includes("/activities") ? (activities === null ? { status: 500, body: {} } : { body: activities }) : { body: session });
  julesStatus.push([session, activities, await capture(() => agents.jules.getStatus("sessions/abc ", creds))]);
}
answers = () => ({ status: 404, body: "gone" });
julesStatus.push(["404", null, await capture(() => agents.jules.getStatus("abc", creds))]);

const otherStatus = [];
const otherCases = {
  devin: [
    { status: "finished", output: "All done", pr_url: "https://pr/2", duration: 12, messages: [{ content: "hi", created_at: "2026-01-02T00:00:00Z" }, {}] },
    { status: "completed" },
    { error: "e", messages: "bad" },
  ],
  "codex-cloud": [
    { status: "completed", result: { pr_url: "https://pr/3", commit_message: "msg", summary: "sum" }, elapsed_time: 5, subagents: [{ name: "a", status: "ok" }] },
    { status: "completed", pr_url: "https://pr/4" },
    { status: "failed", error_message: "em" },
    { status: "running", error: "first", error_message: "second" },
  ],
  "cursor-cloud": [
    { status: "FINISHED", target: { url: "https://pr/5" }, summary: "s", conversation: [{ text: "t", createdAt: "2026-01-03T00:00:00Z" }, { text: 1 }] },
    { status: "expired", error: "late" },
    { status: "weird running thing" },
    {},
    { status: "COMPLETED", target: { prUrl: "https://pr/6", url: "https://other" }, error: 5 },
  ],
};
for (const [provider, list] of Object.entries(otherCases)) {
  for (const data of list) {
    answers = () => ({ body: data });
    const credentials = provider === "cursor-cloud" ? cursorCreds : creds;
    otherStatus.push([provider, data, await capture(() => agents[provider].getStatus("ext/1", credentials))]);
  }
  answers = () => ({ status: 502, body: "down" });
  otherStatus.push([provider, "502", await capture(() => agents[provider].getStatus("ext", creds))]);
}

// ---- Actions ----
const actions = [];
for (const provider of Object.keys(agents)) {
  for (const status of [200, 500]) {
    answers = () => ({ status, body: status === 200 ? {} : "nope" });
    actions.push([provider, "message", status, await capture(() => agents[provider].sendMessage("sessions/e 1", "hello", creds))]);
    actions.push([provider, "approve", status, await capture(() => agents[provider].approvePlan("sessions/e 1", creds))]);
  }
}

// ---- Sources ----
const sourceCases = {
  jules: [
    { sources: [{ name: "sources/github/a/b", githubRepo: { owner: "a", repo: "b", defaultBranch: "main" } }, { githubRepo: { owner: "c" }, githubRepoContext: { startingBranch: " dev " } }, { defaultBranch: "  " }] },
    {},
  ],
  devin: [{}],
  "codex-cloud": [{}],
  "cursor-cloud": [{ repositories: [{ url: "https://github.com/a/b" }, { repository: "https://github.com/c/d", name: "named" }, { name: "nourl" }] }, [{ url: "https://x/y/z" }], { other: 1 }],
};
const listSources = [];
for (const [provider, list] of Object.entries(sourceCases)) {
  for (const data of list) {
    answers = () => ({ body: data });
    listSources.push([provider, data, await capture(() => agents[provider].listSources(creds))]);
  }
}
answers = () => ({ status: 500, body: "x" });
listSources.push(["jules", "500", await capture(() => agents.jules.listSources(creds))]);
listSources.push(["cursor-cloud", "500", await capture(() => agents["cursor-cloud"].listSources(creds))]);

// ---- Schemas and mask ----
const taskInputs = [
  { providerId: "jules", prompt: "p", source: { repoName: "r", repoUrl: "https://github.com/a/b" } },
  { providerId: "devin", prompt: "p", source: { repoName: "r", repoUrl: "https://github.com/a/b", branch: "x" }, options: { autoCreatePr: true, environment: { A: "b" } } },
  { providerId: "cursor", prompt: "p", source: { repoName: "r", repoUrl: "https://github.com/a/b" } },
  { providerId: "jules", prompt: "", source: { repoName: "r", repoUrl: "https://github.com/a/b" } },
  { providerId: "jules", prompt: "x".repeat(10001), source: { repoName: "r", repoUrl: "https://github.com/a/b" } },
  { providerId: "jules", prompt: "x".repeat(10000), source: { repoName: "r", repoUrl: "https://github.com/a/b" } },
  { providerId: "jules", prompt: "p", source: { repoName: "", repoUrl: "https://github.com/a/b" } },
  { providerId: "jules", prompt: "p", source: { repoName: "r", repoUrl: "github.com/a/b" } },
  { providerId: "jules", prompt: "p", source: { repoName: "r", repoUrl: "mailto:a@b.c" } },
  { providerId: "jules", prompt: "p", source: { repoName: "r", repoUrl: "https://github.com/a/b", branch: 1 } },
  { providerId: "jules", prompt: "p", source: { repoName: "r", repoUrl: "https://github.com/a/b" }, options: { environment: { A: 1 } } },
  { providerId: "jules", prompt: "p", source: { repoName: "r", repoUrl: "https://github.com/a/b" }, options: null },
  { providerId: "jules", prompt: "p" },
];
const taskSchema = taskInputs.map((input) => [input, types.CreateCloudAgentTaskSchema.safeParse(input).success]);
const masks = ["", "abc", "abcd", "abcde", "sk-1234567890"].map((key) => [key, maskApiKey(key)]);

writeFileSync(out, `${JSON.stringify({ mapStatus, creates, julesStatus, otherStatus, actions, listSources, taskSchema, masks }, null, 1)}\n`);
