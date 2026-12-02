/**
 * The orchestration canvas model (legacy
 * src/app/(dashboard)/dashboard/orchestration/model/{fromA2A,fromCloudAgent,fromConductor,
 * mergeSnapshot,filterSnapshot}.ts) over the native cloud agent, A2A and Conductor
 * snapshots. Pure functions; the page only renders them.
 */
import { listA2aTasks, type A2aTask } from "./a2a";
import { listCloudAgentTasks, type CloudAgentTask } from "./cloudAgents";
import { getFleet, type FleetRunner, type FleetSnapshot, type FleetTask } from "./conductor";

export type OrchState = "queued" | "running" | "waiting_approval" | "succeeded" | "failed" | "cancelled";
export type OrchSource = "cloud-agent" | "a2a" | "conductor";

export const ORCH_STATES: OrchState[] = [
  "queued",
  "running",
  "waiting_approval",
  "succeeded",
  "failed",
  "cancelled",
];
export const ORCH_SOURCES: { id: OrchSource; label: string }[] = [
  { id: "cloud-agent", label: "Cloud Agent" },
  { id: "a2a", label: "A2A" },
  { id: "conductor", label: "Conductor" },
];

/** Legacy `STALE_COMPLETED_MS`: work finished over 10 minutes ago leaves the live view. */
export const STALE_COMPLETED_MS = 600_000;
/** Legacy `MAX_WORK_NODES`: beyond this, each source folds its oldest work into "+N more". */
export const MAX_WORK_NODES = 40;

const TERMINAL: ReadonlySet<OrchState> = new Set(["succeeded", "failed", "cancelled"]);

export interface OrchActivity {
  label: string;
  sublabel?: string;
  state: OrchState;
}

export interface OrchWork {
  id: string;
  sourceId: string;
  source: OrchSource;
  kind: "task" | "runner";
  state: OrchState;
  label: string;
  sublabel?: string;
  provider: string | null;
  startedAt?: string;
  updatedAt?: string;
  endedAt?: string;
  cost?: number;
  activity?: OrchActivity;
  mirrorOf?: string;
}

export interface OrchSourceView {
  source: OrchSource;
  label: string;
  counts: Partial<Record<OrchState, number>>;
  work: OrchWork[];
  overflow: Partial<Record<OrchState, number>> | null;
  issue?: "error" | "offline";
  error?: string;
}

export interface OrchSnapshot {
  sources: OrchSourceView[];
  generatedAt: string;
}

function truncate(text: string, max = 60): string {
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

const A2A_STATES: Record<string, OrchState> = {
  submitted: "queued",
  working: "running",
  completed: "succeeded",
  failed: "failed",
  cancelled: "cancelled",
};

/** Legacy `fromA2A`. */
export function fromA2A(tasks: A2aTask[]): OrchWork[] {
  return tasks.map((task) => {
    const mapped = A2A_STATES[task.state];
    const state = mapped ?? "failed";
    const firstUser = task.input?.messages?.find((message) => message.role === "user")?.content ?? "";
    const conductor = (task.metadata?.conductor as { task_id?: unknown } | undefined)?.task_id;
    return {
      id: `a2a:${task.id}`,
      sourceId: task.id,
      source: "a2a",
      kind: "task",
      state,
      label: task.skill,
      sublabel: mapped ? truncate(String(firstUser)) : `unknown state: ${String(task.state)}`,
      provider: null,
      startedAt: task.createdAt,
      updatedAt: task.updatedAt,
      endedAt: TERMINAL.has(state) ? task.updatedAt : undefined,
      mirrorOf: typeof conductor === "string" ? conductor : undefined,
    };
  });
}

const CLOUD_STATES: Record<string, OrchState> = {
  queued: "queued",
  running: "running",
  awaiting_approval: "waiting_approval",
  completed: "succeeded",
  failed: "failed",
  cancelled: "cancelled",
};

/** Legacy `fromCloudAgent`: a running task shows its latest activity. */
export function fromCloudAgent(tasks: CloudAgentTask[]): OrchWork[] {
  return tasks.map((task) => {
    const mapped = CLOUD_STATES[task.status];
    const state = mapped ?? "failed";
    const last = task.activities[task.activities.length - 1];
    const cost = (task.result as Record<string, unknown> | null)?.cost;
    return {
      id: `cloud-agent:${task.id}`,
      sourceId: task.id,
      source: "cloud-agent",
      kind: "task",
      state,
      label: truncate(task.prompt),
      sublabel: mapped ? task.providerId : `${task.providerId} — unknown status: ${String(task.status)}`,
      provider: task.providerId,
      startedAt: task.createdAt,
      updatedAt: task.updatedAt,
      endedAt: task.completedAt ?? undefined,
      cost: typeof cost === "number" ? cost : undefined,
      activity:
        state === "running" && last
          ? { label: truncate(last.content), sublabel: last.type, state }
          : undefined,
    };
  });
}

function hubStatus(status: string): OrchState | null {
  const value = status.toLowerCase();
  if (value === "queued" || value === "pending") return "queued";
  if (value === "running" || value === "working" || value === "scheduled") return "running";
  if (value === "done" || value === "completed" || value === "succeeded") return "succeeded";
  if (value === "failed" || value === "error") return "failed";
  if (value === "cancelled" || value === "canceled") return "cancelled";
  return null;
}

function conductorTask(task: FleetTask): OrchWork {
  const mapped = hubStatus(task.status);
  const state = mapped ?? "failed";
  return {
    id: `conductor:task:${task.id}`,
    sourceId: task.id,
    source: "conductor",
    kind: "task",
    state,
    label: task.summary ?? task.id,
    sublabel: mapped ? (task.repo ?? task.mode) : `unknown status: ${task.status}`,
    provider: task.runner,
    updatedAt: task.updated_at ?? undefined,
    endedAt: TERMINAL.has(state) ? (task.updated_at ?? undefined) : undefined,
  };
}

function runnerState(runner: FleetRunner, active: FleetTask | undefined): OrchState {
  if (!runner.online) return "failed";
  if (runner.draining) return "cancelled";
  return active ? "running" : "queued";
}

/** Legacy `fromConductor`: runners (with their running task) and the other hub tasks. */
export function fromConductor(fleet: FleetSnapshot): OrchWork[] {
  if (fleet.offline) return [];
  const runnerIds = new Set(fleet.runners.map((runner) => runner.id));
  const activeByRunner = new Map<string, FleetTask>();
  for (const task of fleet.tasks) {
    if (task.runner && runnerIds.has(task.runner) && hubStatus(task.status) === "running") {
      activeByRunner.set(task.runner, task);
    }
  }
  const runners: OrchWork[] = fleet.runners.map((runner) => {
    const active = activeByRunner.get(runner.id);
    const activeNode = active ? conductorTask(active) : undefined;
    return {
      id: `conductor:runner:${runner.id}`,
      sourceId: runner.id,
      source: "conductor",
      kind: "runner",
      state: runnerState(runner, active),
      label: runner.name,
      sublabel: runner.clis.join(", "),
      provider: null,
      activity: activeNode
        ? { label: activeNode.label, sublabel: activeNode.sublabel, state: activeNode.state }
        : undefined,
    };
  });
  const tasks = fleet.tasks
    .filter((task) => !(task.runner && activeByRunner.get(task.runner)?.id === task.id))
    .map(conductorTask);
  return [...runners, ...tasks];
}

export interface OrchParts {
  cloudAgent: OrchWork[] | Error;
  a2a: OrchWork[] | Error;
  conductor: OrchWork[] | Error | "offline";
}

/** Legacy `mergeSnapshot`: mirror dedupe, stale completed work, the node cap and source issues. */
export function mergeSnapshot(parts: OrchParts, now: number, showCompleted: boolean): OrchSnapshot {
  const lists: Record<OrchSource, OrchWork[]> = {
    "cloud-agent": Array.isArray(parts.cloudAgent) ? parts.cloudAgent : [],
    a2a: Array.isArray(parts.a2a) ? parts.a2a : [],
    conductor: Array.isArray(parts.conductor) ? parts.conductor : [],
  };
  // An A2A task mirroring a hub task the Conductor lists is shown once, on the hub side.
  const hubTasks = new Map(
    lists.conductor.filter((work) => work.kind === "task").map((work) => [work.sourceId, work])
  );
  lists.a2a = lists.a2a.filter((work) => {
    const mirrored = work.mirrorOf ? hubTasks.get(work.mirrorOf) : undefined;
    if (mirrored) mirrored.mirrorOf = work.id;
    return !mirrored;
  });
  const counts = Object.fromEntries(
    ORCH_SOURCES.map(({ id }) => {
      const tally: Partial<Record<OrchState, number>> = {};
      for (const work of lists[id]) tally[work.state] = (tally[work.state] ?? 0) + 1;
      return [id, tally];
    })
  ) as Record<OrchSource, Partial<Record<OrchState, number>>>;
  if (!showCompleted) {
    for (const { id } of ORCH_SOURCES) {
      lists[id] = lists[id].filter(
        (work) => !(TERMINAL.has(work.state) && work.endedAt && now - Date.parse(work.endedAt) > STALE_COMPLETED_MS)
      );
    }
  }
  const total = ORCH_SOURCES.reduce((sum, { id }) => sum + lists[id].length, 0);
  const populated = ORCH_SOURCES.filter(({ id }) => lists[id].length > 0).length;
  const budget = total > MAX_WORK_NODES ? Math.max(1, Math.floor(MAX_WORK_NODES / Math.max(1, populated))) : Infinity;
  const sources: OrchSourceView[] = [];
  for (const { id, label } of ORCH_SOURCES) {
    const part = id === "cloud-agent" ? parts.cloudAgent : id === "a2a" ? parts.a2a : parts.conductor;
    let work = lists[id];
    let overflow: Partial<Record<OrchState, number>> | null = null;
    if (work.length > budget) {
      work = [...work].sort((a, b) => Date.parse(b.updatedAt ?? "0") - Date.parse(a.updatedAt ?? "0"));
      overflow = {};
      for (const dropped of work.slice(budget)) overflow[dropped.state] = (overflow[dropped.state] ?? 0) + 1;
      work = work.slice(0, budget);
    }
    const view: OrchSourceView = { source: id, label, counts: counts[id], work, overflow };
    if (part === "offline") view.issue = "offline";
    else if (part instanceof Error) {
      view.issue = "error";
      view.error = part.message;
    }
    if (work.length > 0 || overflow || view.issue) sources.push(view);
  }
  return { sources, generatedAt: new Date(now).toISOString() };
}

export interface OrchFilter {
  q: string;
  states: ReadonlySet<OrchState>;
  sources: ReadonlySet<OrchSource>;
}

/** Legacy `filterSnapshot`: work matching the text, states and sources; sources always stay. */
export function filterSnapshot(snapshot: OrchSnapshot, filter: OrchFilter): OrchSnapshot {
  const q = filter.q.trim().toLowerCase();
  if (!q && filter.states.size === 0 && filter.sources.size === 0) return snapshot;
  return {
    ...snapshot,
    sources: snapshot.sources.map((view) => ({
      ...view,
      work: view.work.filter((work) => {
        if (q && !`${work.label} ${work.sublabel ?? ""} ${work.id}`.toLowerCase().includes(q)) return false;
        if (filter.states.size > 0 && !filter.states.has(work.state)) return false;
        if (filter.sources.size > 0 && !filter.sources.has(work.source)) return false;
        return true;
      }),
    })),
  };
}

/** Legacy `useOrchestrationSnapshot` fetch: the three sources, each failing on its own. */
export async function loadOrchestration(signal?: AbortSignal): Promise<OrchParts> {
  const [cloud, a2a, fleet] = await Promise.allSettled([
    listCloudAgentTasks(signal),
    listA2aTasks({ limit: 200 }, signal),
    getFleet(signal),
  ]);
  const failure = (reason: unknown) => (reason instanceof Error ? reason : new Error("Request failed"));
  return {
    cloudAgent: cloud.status === "fulfilled" ? fromCloudAgent(cloud.value) : failure(cloud.reason),
    a2a: a2a.status === "fulfilled" ? fromA2A(a2a.value.tasks) : failure(a2a.reason),
    conductor:
      fleet.status === "fulfilled"
        ? fleet.value.offline
          ? "offline"
          : fromConductor(fleet.value)
        : failure(fleet.reason),
  };
}
