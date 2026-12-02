import { useEffect, useMemo, useState } from "react";
import { cancelA2aTask } from "./api/a2a";
import { cloudAgentTaskAction } from "./api/cloudAgents";
import { cancelConductorTask } from "./api/conductor";
import {
  filterSnapshot,
  loadOrchestration,
  mergeSnapshot,
  ORCH_SOURCES,
  ORCH_STATES,
  type OrchParts,
  type OrchSource,
  type OrchState,
  type OrchWork,
} from "./api/orchestration";

const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";
const chipClass = (on: boolean) =>
  `rounded-full border px-2 py-0.5 text-xs ${on ? "border-primary bg-primary/10 text-text-main" : "border-border text-text-muted"}`;

/** Legacy theme-aware status colors of the canvas. */
const STATE_COLOR: Record<OrchState, string> = {
  queued: "#94a3b8",
  running: "#f59e0b",
  waiting_approval: "#8b5cf6",
  succeeded: "#22c55e",
  failed: "#ef4444",
  cancelled: "#94a3b8",
};
const STATE_LABEL: Record<OrchState, string> = {
  queued: "Queued",
  running: "Running",
  waiting_approval: "Awaiting approval",
  succeeded: "Succeeded",
  failed: "Failed",
  cancelled: "Cancelled",
};
/** The legacy background poll; agent task updates also land within it. */
const POLL_MS = 5_000;

function toggle<T>(set: ReadonlySet<T>, value: T): Set<T> {
  const next = new Set(set);
  if (next.has(value)) next.delete(value);
  else next.add(value);
  return next;
}

function Dot({ state }: { state: OrchState }) {
  return (
    <span
      className={`inline-block h-2 w-2 rounded-full ${state === "running" ? "animate-pulse" : ""}`}
      style={{ background: STATE_COLOR[state] }}
      title={STATE_LABEL[state]}
    />
  );
}

function since(iso: string | undefined, now: number): string {
  if (!iso) return "";
  const seconds = Math.max(0, Math.round((now - Date.parse(iso)) / 1000));
  if (seconds < 60) return `${seconds}s ago`;
  if (seconds < 3600) return `${Math.round(seconds / 60)}m ago`;
  return `${Math.round(seconds / 3600)}h ago`;
}

export default function Orchestration() {
  const [parts, setParts] = useState<OrchParts | null>(null);
  const [loadedAt, setLoadedAt] = useState(0);
  const [tick, setTick] = useState(0);
  const [showCompleted, setShowCompleted] = useState(false);
  const [q, setQ] = useState("");
  const [states, setStates] = useState<ReadonlySet<OrchState>>(new Set());
  const [sources, setSources] = useState<ReadonlySet<OrchSource>>(new Set());
  const [selected, setSelected] = useState<OrchWork | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void loadOrchestration(controller.signal)
      .then((next) => {
        setParts(next);
        setLoadedAt(Date.now());
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load the orchestration sources");
      });
    const timer = window.setTimeout(() => setTick((value) => value + 1), POLL_MS);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
    };
  }, [tick]);

  const snapshot = useMemo(
    () =>
      parts
        ? filterSnapshot(mergeSnapshot(parts, loadedAt, showCompleted), { q, states, sources })
        : null,
    [parts, loadedAt, showCompleted, q, states, sources]
  );

  const cancel = async (work: OrchWork) => {
    setBusy(true);
    setError("");
    try {
      if (work.source === "a2a") await cancelA2aTask(work.sourceId);
      else if (work.source === "cloud-agent") await cloudAgentTaskAction(work.sourceId, { action: "cancel" });
      else await cancelConductorTask(work.sourceId);
      setSelected(null);
      setTick((value) => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Cancel failed");
    } finally {
      setBusy(false);
    }
  };

  const cancellable = (work: OrchWork) =>
    work.kind === "task" && (work.state === "queued" || work.state === "running" || work.state === "waiting_approval");

  return (
    <div className="flex flex-col gap-4">
      <header>
        <h1 className="text-xl font-semibold text-text-main">Orchestration</h1>
        <p className="text-sm text-text-muted">
          Live view of the work the router orchestrates: cloud agent tasks, A2A tasks and the Conductor fleet,
          refreshed every {POLL_MS / 1000} seconds. Finished work leaves the view after ten minutes unless completed
          work is shown.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}

      <div className="flex flex-wrap items-center gap-2">
        <input
          className="w-56 rounded border border-border bg-surface px-3 py-1.5 text-sm text-text-main"
          placeholder="Filter work"
          value={q}
          onChange={(event) => setQ(event.target.value)}
        />
        {ORCH_STATES.map((state) => (
          <button key={state} className={chipClass(states.has(state))} onClick={() => setStates(toggle(states, state))}>
            {STATE_LABEL[state]}
          </button>
        ))}
        {ORCH_SOURCES.map((source) => (
          <button
            key={source.id}
            className={chipClass(sources.has(source.id))}
            onClick={() => setSources(toggle(sources, source.id))}
          >
            {source.label}
          </button>
        ))}
        <label className="flex items-center gap-1 text-sm text-text-muted">
          <input type="checkbox" checked={showCompleted} onChange={(event) => setShowCompleted(event.target.checked)} />
          Show completed
        </label>
        <button className={buttonClass} onClick={() => setTick((value) => value + 1)}>
          Refresh
        </button>
      </div>

      {!snapshot && <p className="text-sm text-text-muted">Loading…</p>}
      {snapshot && snapshot.sources.length === 0 && (
        <p className="text-sm text-text-muted">No orchestrated work right now.</p>
      )}
      {snapshot && snapshot.sources.length > 0 && (
        <div className="flex gap-4 overflow-x-auto pb-2">
          <div className="flex shrink-0 flex-col items-center justify-start pt-2">
            <div className="rounded-lg border border-border bg-surface px-4 py-3 text-sm font-medium text-text-main">
              RedRouter
            </div>
          </div>
          {snapshot.sources.map((view) => (
            <section
              key={view.source}
              className="flex w-72 shrink-0 flex-col gap-2 border-l-2 border-border pl-3"
            >
              <div className="rounded-lg border border-border bg-surface px-3 py-2">
                <div className="flex items-center justify-between">
                  <span className="font-medium text-text-main">{view.label}</span>
                  {view.issue && (
                    <span className="text-xs text-red-500" title={view.error}>
                      {view.issue === "offline" ? "offline" : "unavailable"}
                    </span>
                  )}
                </div>
                <div className="mt-1 flex flex-wrap gap-2 text-xs text-text-muted">
                  {ORCH_STATES.filter((state) => view.counts[state]).map((state) => (
                    <span key={state} className="flex items-center gap-1">
                      <Dot state={state} /> {view.counts[state]}
                    </span>
                  ))}
                </div>
              </div>
              {view.work.map((work) => (
                <button
                  key={work.id}
                  className="ml-3 flex flex-col gap-1 rounded border border-border px-3 py-2 text-left text-sm hover:bg-surface"
                  style={{ borderLeft: `3px solid ${STATE_COLOR[work.state]}` }}
                  onClick={() => setSelected(work)}
                >
                  <span className="flex items-center gap-2 text-text-main">
                    <Dot state={work.state} />
                    <span className="truncate">{work.label}</span>
                  </span>
                  {work.sublabel && <span className="truncate text-xs text-text-muted">{work.sublabel}</span>}
                  {work.activity && (
                    <span className="truncate border-l border-border pl-2 text-xs text-text-muted">
                      {work.activity.sublabel ? `${work.activity.sublabel}: ` : ""}
                      {work.activity.label}
                    </span>
                  )}
                  {work.mirrorOf && <span className="text-xs text-text-muted">mirrored from A2A</span>}
                </button>
              ))}
              {view.overflow && (
                <div className="ml-3 rounded border border-dashed border-border px-3 py-2 text-xs text-text-muted">
                  +{Object.values(view.overflow).reduce((sum, count) => sum + (count ?? 0), 0)} more
                </div>
              )}
            </section>
          ))}
        </div>
      )}

      {selected && (
        <aside className="flex flex-col gap-2 rounded border border-border p-3 text-sm">
          <div className="flex items-center gap-2">
            <Dot state={selected.state} />
            <h2 className="font-medium text-text-main">{selected.label}</h2>
            <span className="text-text-muted">{STATE_LABEL[selected.state]}</span>
            <button className={buttonClass} onClick={() => setSelected(null)}>
              Close
            </button>
          </div>
          <dl className="grid grid-cols-[8rem_1fr] gap-1">
            <dt className="text-text-muted">Source</dt>
            <dd>{ORCH_SOURCES.find((source) => source.id === selected.source)?.label}</dd>
            <dt className="text-text-muted">Id</dt>
            <dd className="break-all">{selected.sourceId}</dd>
            {selected.sublabel && (
              <>
                <dt className="text-text-muted">Detail</dt>
                <dd className="break-all">{selected.sublabel}</dd>
              </>
            )}
            {selected.startedAt && (
              <>
                <dt className="text-text-muted">Started</dt>
                <dd>{since(selected.startedAt, loadedAt)}</dd>
              </>
            )}
            {selected.updatedAt && (
              <>
                <dt className="text-text-muted">Updated</dt>
                <dd>{since(selected.updatedAt, loadedAt)}</dd>
              </>
            )}
            {selected.cost !== undefined && (
              <>
                <dt className="text-text-muted">Cost</dt>
                <dd>{selected.cost}</dd>
              </>
            )}
          </dl>
          {cancellable(selected) && (
            <button className={buttonClass} disabled={busy} onClick={() => void cancel(selected)}>
              Cancel
            </button>
          )}
        </aside>
      )}
    </div>
  );
}
