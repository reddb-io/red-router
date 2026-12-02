// The Conductor bridge (src/lib/conductor/bridge.ts: the event state mapping,
// the incremental SSE parser and the mirror into the A2A task manager;
// fleetSkills.ts: the Agent Card fleet skills; hubProxy.ts: the whitelisted
// fleet snapshot, the task detail and the hub task creation and cancel),
// pinned for rust/red-routerd/src/conductor.rs.
//
// The hub calls run against a stubbed fetch; the mirror runs on the real
// A2ATaskManager with a no-op persistence.
import { writeFileSync } from "node:fs";

const root = process.argv[2].endsWith("/") ? process.argv[2] : `${process.argv[2]}/`;
const out = process.argv[3];

const bridge = await import(`${root}src/lib/conductor/bridge.ts`);
const fleet = await import(`${root}src/lib/conductor/fleetSkills.ts`);
const hub = await import(`${root}src/lib/conductor/hubProxy.ts`);
const { A2ATaskManager } = await import(`${root}src/lib/a2a/taskManager.ts`);

const HUB = "http://hub.test";
process.env.CONDUCTOR_HUB_URL = HUB;
process.env.CONDUCTOR_HUB_TOKEN = "hub-token";
delete process.env.CONDUCTOR_ORCHESTRATOR_TOKEN;

// ---- State mapping ----
const types = [
  "task.created",
  "task.scheduled",
  "task.input_required",
  "task.completed",
  "task.failed",
  "task.canceled",
  "task.cancelled",
  "runner.online",
  "council.vote",
  "",
  "TASK.CREATED",
];
const states = types.map((type) => [type, bridge.conductorStateFor(type)]);

// ---- SSE parser ----
const sseInputs = [
  ["id: 1\nevent: task.created\ndata: {\"payload\":{}}\n\n"],
  ["id: 1\nev", "ent: a\ndata: x\n", "\nid: 2\n", "data: y\n\n"],
  [": ping\n\n", "id:3\nevent:b\ndata:  spaced\ndata: two\n\n"],
  ["data: only\n\n", ": c\nid: 4\n\n"],
  ["id: 5\r\nevent: c\r\ndata: z\r\n\r\n", "\n\n"],
  ["idx: 6\nevent : d\ndata:\n\n"],
  ["", "id: 7\n", "\n"],
];
const sse = sseInputs.map((chunks) => {
  const parser = new bridge.SseParser();
  return [chunks, chunks.map((chunk) => parser.push(chunk))];
});

// ---- Mirror ----
const noop = { upsert() {}, appendEvent() {}, purge() {} };
const sequences = [
  [
    ["task.created", { task_id: "c1", mode: "solo", from: "faro" }],
    ["task.scheduled", { task_id: "c1", runner_id: "r1" }],
    ["task.completed", { task_id: "c1", manifest: { summary: "done", branch: "b1", error: 5 } }],
    ["task.failed", { task_id: "c1" }],
  ],
  [["task.completed", { task_id: "c2", manifest: { summary: "s" } }]],
  [
    ["task.input_required", { task_id: "c3", mode: 7 }],
    ["task.scheduled", { task_id: "c3", runner_id: 9 }],
    ["task.canceled", { task_id: "c3" }],
    ["task.completed", { task_id: "c3" }],
  ],
  [
    ["task.created", { task_id: "c4" }],
    ["task.created", { task_id: "c4", mode: "council" }],
    ["task.failed", { task_id: "c4", manifest: { error: "boom", branch: null } }],
  ],
  [
    ["runner.online", { task_id: "c5" }],
    ["task.scheduled", { mode: "x" }],
    ["task.scheduled", { task_id: 5 }],
    ["task.failed", { task_id: "c6", manifest: "bad" }],
  ],
];
const mirror = sequences.map((events) => {
  const tm = new A2ATaskManager(5, noop);
  const index = new Map();
  events.forEach(([type, payload], i) => bridge.applyConductorEvent(tm, index, { id: String(i), type, payload }));
  const tasks = {};
  for (const [conductorId, id] of index) {
    const task = tm.getTask(id);
    tasks[conductorId] = {
      skill: task.skill,
      state: task.state,
      content: task.input.messages[0].content,
      metadata: JSON.parse(JSON.stringify(task.metadata)),
      states: task.events.map((event) => event.state),
    };
  }
  return [events, tasks];
});

// ---- Fleet skills ----
const stub = (answers) => async (url, init) => {
  const answer = answers(url, init);
  if (answer instanceof Error) throw answer;
  return new Response(typeof answer.body === "string" ? answer.body : JSON.stringify(answer.body), { status: answer.status ?? 200 });
};
const runnerSets = [
  [],
  [
    { online: true, capabilities: { clis: [{ profile: "codex", models: [{ id: "gpt-5" }, { id: "o3" }] }], skills: ["review", "code"] } },
    { capabilities: { clis: [{ profile: "claude" }, { profile: "codex", models: [{ id: "gpt-5" }] }], skills: ["code"] } },
    { online: false, capabilities: { clis: [{ profile: "gemini" }], skills: ["hidden"] } },
  ],
  [{ capabilities: { clis: [{ profile: "b", models: Array.from({ length: 10 }, (_, i) => ({ id: `m${9 - i}` })) }, { profile: "a" }] } }],
  [{ capabilities: {} }],
  [{ online: "yes", capabilities: {} }],
  { not: "an array" },
  [{ capabilities: { clis: [{ profile: "Zeta" }, { profile: "alpha" }, { profile: "Beta" }] } }],
];
const fleetSkills = [];
for (const runners of runnerSets) {
  fleet.clearFleetSkillsCache();
  const seen = [];
  const skills = await fleet.getFleetSkills({
    fetchImpl: stub((url, init) => {
      seen.push([url, init.headers]);
      return { body: runners };
    }),
  });
  fleetSkills.push([runners, skills, seen]);
}
for (const failure of [{ status: 500, body: [] }, new Error("offline"), { body: "not json" }]) {
  fleet.clearFleetSkillsCache();
  fleetSkills.push([String(failure.status ?? failure.message ?? failure.body), await fleet.getFleetSkills({ fetchImpl: stub(() => failure) }), []]);
}

// ---- Fleet snapshot and task detail ----
const hubTasks = [
  { id: "t1", status: "running", mode: "council", repo: { url: "https://g/r", base_ref: "dev" }, spec: { prompt: "p" }, assigned_runner: "r1", manifest: { summary: "s", branch: "b", error: null, tests: { passed: 3 } }, requirements: { cli: "codex", model: "gpt-5" }, council: { votes: 2 }, created_at: "2026-01-01T00:00:00Z", updated_at: "2026-01-02T00:00:00Z", extra: "dropped" },
  { id: "t2", status: "queued" },
  { id: "t3", status: "done", repo: null, manifest: null, requirements: "odd", assigned_runner: null },
  { id: "t4", status: "done", requirements: { cli: 5 } },
];
const hubRunners = [
  { id: "r1", online: true, draining: true, capabilities: { name: "box", clis: [{ profile: "codex" }, { profile: "claude" }] }, token: "secret" },
  { id: "r2", capabilities: {} },
  { id: "r3", online: false, capabilities: { clis: [] } },
];
const snapshotCases = [
  ["ok", (url) => ({ body: url.endsWith("/v1/runners") ? hubRunners : hubTasks })],
  ["runners-down", (url) => (url.endsWith("/v1/runners") ? { status: 502, body: {} } : { body: hubTasks })],
  ["bad-shape", (url) => ({ body: url.endsWith("/v1/runners") ? [{ id: "x" }] : hubTasks })],
  ["bad-task", (url) => ({ body: url.endsWith("/v1/runners") ? [] : [{ id: "t", status: 5 }] })],
  ["throws", () => new Error("down")],
];
const snapshots = [];
for (const [name, answers] of snapshotCases) {
  snapshots.push([name, await hub.getFleetSnapshot({ fetchImpl: stub(answers) })]);
}
const details = [];
for (const task of [...hubTasks, { id: "bad" }]) {
  const seen = [];
  const detail = await hub.getConductorTaskDetail(`${task.id}/x y`, {
    fetchImpl: stub((url) => {
      seen.push(url);
      return { body: task };
    }),
  });
  details.push([task, detail, seen]);
}
details.push(["404", await hub.getConductorTaskDetail("t", { fetchImpl: stub(() => ({ status: 404, body: {} })) }), []]);

// ---- Task creation and cancel ----
const createInputs = [
  { repoUrl: "https://g/r", prompt: "fix it" },
  { repoUrl: "https://g/r", prompt: "p", baseRef: "  dev ", mode: " council ", cli: " codex ", model: " gpt-5 " },
  { repoUrl: "u", prompt: "p", baseRef: "   ", mode: "", cli: "  ", model: "" },
];
const creates = [];
for (const [token, answer] of [
  [undefined, { status: 201, body: { id: "new-1", extra: 1 } }],
  ["orch-token", { status: 200, body: { id: "new-2" } }],
  [undefined, { status: 409, body: { error: "secret" } }],
  [undefined, { status: 201, body: { nope: 1 } }],
  [undefined, new Error("down")],
]) {
  if (token) process.env.CONDUCTOR_ORCHESTRATOR_TOKEN = token;
  else delete process.env.CONDUCTOR_ORCHESTRATOR_TOKEN;
  for (const input of createInputs) {
    const seen = [];
    const result = await hub.createConductorTask(input, {
      fetchImpl: stub((url, init) => {
        seen.push([url, init.method, init.headers, JSON.parse(init.body)]);
        return answer;
      }),
    });
    creates.push([token ?? null, answer instanceof Error ? null : answer, input, result, seen]);
  }
}
delete process.env.CONDUCTOR_ORCHESTRATOR_TOKEN;
const cancels = [];
for (const answer of [{ status: 200, body: {} }, { status: 404, body: { error: "x" } }, new Error("down")]) {
  const seen = [];
  const result = await hub.cancelConductorTask("a/b", {
    fetchImpl: stub((url, init) => {
      seen.push([url, init.method, init.headers]);
      return answer;
    }),
  });
  cancels.push([answer instanceof Error ? null : answer.status, result, seen]);
}
delete process.env.CONDUCTOR_HUB_URL;
const unconfigured = {
  create: await hub.createConductorTask(createInputs[0]),
  cancel: await hub.cancelConductorTask("t"),
  snapshot: await hub.getFleetSnapshot(),
  detail: await hub.getConductorTaskDetail("t"),
  skills: await (fleet.clearFleetSkillsCache(), fleet.getFleetSkills()),
};

writeFileSync(out, `${JSON.stringify({ states, sse, mirror, fleetSkills, snapshots, details, creates, cancels, unconfigured }, null, 1)}\n`);
