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
import {
  Button,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  Surface,
  TextInput,
} from "./components";
/** Semantic status colors for the canvas. */
const STATE_COLOR: Record<OrchState, string> = {
  queued: "var(--reddb-color-ink-muted)",
  running: "var(--reddb-color-feedback-warning-foreground)",
  waiting_approval: "var(--reddb-color-feedback-info-foreground)",
  succeeded: "var(--reddb-color-feedback-success-foreground)",
  failed: "var(--reddb-color-feedback-danger-foreground)",
  cancelled: "var(--reddb-color-ink-muted)",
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
        <PageTitle className="text-foreground">Orchestration</PageTitle>
        <p className="text-sm text-ink-muted">
          Live view of the work the router orchestrates: cloud agent tasks, A2A tasks and the Conductor fleet,
          refreshed every {POLL_MS / 1000} seconds. Finished work leaves the view after ten minutes unless completed
          work is shown.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}

      <div className="flex flex-wrap items-center gap-2">
        <TextInput
          className="w-56"
          placeholder="Filter work"
          value={q}
          onChange={(event) => setQ(event.target.value)}
        />
        {ORCH_STATES.map((state) => (
          <Button variant="secondary" size="sm" aria-pressed={states.has(state)} key={state} onClick={() => setStates(toggle(states, state))}>
            {STATE_LABEL[state]}
          </Button>
        ))}
        {ORCH_SOURCES.map((source) => (
          <Button variant="secondary" size="sm" aria-pressed={sources.has(source.id)}
            key={source.id}
            onClick={() => setSources(toggle(sources, source.id))}
          >
            {source.label}
          </Button>
        ))}
        <FieldLabel className="flex items-center gap-1 text-sm text-ink-muted">
          <TextInput type="checkbox" checked={showCompleted} onChange={(event) => setShowCompleted(event.target.checked)} />
          Show completed
        </FieldLabel>
        <Button variant="secondary" type="submit" onClick={() => setTick((value) => value + 1)}>
          Refresh
        </Button>
      </div>

      {!snapshot && <LoadingStatus>Loading…</LoadingStatus>}
      {snapshot && snapshot.sources.length === 0 && (
        <p className="text-sm text-ink-muted">No orchestrated work right now.</p>
      )}
      {snapshot && snapshot.sources.length > 0 && (
        <div className="flex gap-4 overflow-x-auto pb-2">
          <div className="flex shrink-0 flex-col items-center justify-start pt-2">
            <Surface className="px-4 py-3 text-sm font-medium text-foreground">
              RedRouter
            </Surface>
          </div>
          {snapshot.sources.map((view) => (
            <section
              key={view.source}
              className="flex w-72 shrink-0 flex-col gap-2 border-l-2 border-elevation-base-border pl-3"
            >
              <Surface className="px-3 py-2">
                <div className="flex items-center justify-between">
                  <span className="font-medium text-foreground">{view.label}</span>
                  {view.issue && (
                    <span className="text-xs text-feedback-danger-foreground" title={view.error}>
                      {view.issue === "offline" ? "offline" : "unavailable"}
                    </span>
                  )}
                </div>
                <div className="mt-1 flex flex-wrap gap-2 text-xs text-ink-muted">
                  {ORCH_STATES.filter((state) => view.counts[state]).map((state) => (
                    <span key={state} className="flex items-center gap-1">
                      <Dot state={state} /> {view.counts[state]}
                    </span>
                  ))}
                </div>
              </Surface>
              {view.work.map((work) => (
                <Button variant="secondary" type="submit"
                  key={work.id}
                  className="ml-3 flex flex-col gap-1 text-left"
                  style={{ borderInlineStart: `3px solid ${STATE_COLOR[work.state]}` }}
                  onClick={() => setSelected(work)}
                >
                  <span className="flex items-center gap-2 text-foreground">
                    <Dot state={work.state} />
                    <span className="truncate">{work.label}</span>
                  </span>
                  {work.sublabel && <span className="truncate text-xs text-ink-muted">{work.sublabel}</span>}
                  {work.activity && (
                    <span className="truncate border-l border-elevation-base-border pl-2 text-xs text-ink-muted">
                      {work.activity.sublabel ? `${work.activity.sublabel}: ` : ""}
                      {work.activity.label}
                    </span>
                  )}
                  {work.mirrorOf && <span className="text-xs text-ink-muted">mirrored from A2A</span>}
                </Button>
              ))}
              {view.overflow && (
                <Surface className="ml-3 border-dashed px-3 py-2 text-xs text-ink-muted">
                  +{Object.values(view.overflow).reduce((sum, count) => sum + (count ?? 0), 0)} more
                </Surface>
              )}
            </section>
          ))}
        </div>
      )}

      {selected && (
        <aside className="flex flex-col gap-2 rounded border border-elevation-base-border p-3 text-sm">
          <div className="flex items-center gap-2">
            <Dot state={selected.state} />
            <SectionTitle className="text-foreground">{selected.label}</SectionTitle>
            <span className="text-ink-muted">{STATE_LABEL[selected.state]}</span>
            <Button variant="secondary" type="submit" onClick={() => setSelected(null)}>
              Close
            </Button>
          </div>
          <dl className="grid grid-cols-[8rem_1fr] gap-1">
            <dt className="text-ink-muted">Source</dt>
            <dd>{ORCH_SOURCES.find((source) => source.id === selected.source)?.label}</dd>
            <dt className="text-ink-muted">Id</dt>
            <dd className="break-all">{selected.sourceId}</dd>
            {selected.sublabel && (
              <>
                <dt className="text-ink-muted">Detail</dt>
                <dd className="break-all">{selected.sublabel}</dd>
              </>
            )}
            {selected.startedAt && (
              <>
                <dt className="text-ink-muted">Started</dt>
                <dd>{since(selected.startedAt, loadedAt)}</dd>
              </>
            )}
            {selected.updatedAt && (
              <>
                <dt className="text-ink-muted">Updated</dt>
                <dd>{since(selected.updatedAt, loadedAt)}</dd>
              </>
            )}
            {selected.cost !== undefined && (
              <>
                <dt className="text-ink-muted">Cost</dt>
                <dd>{selected.cost}</dd>
              </>
            )}
          </dl>
          {cancellable(selected) && (
            <Button variant="secondary" type="submit" disabled={busy} onClick={() => void cancel(selected)}>
              Cancel
            </Button>
          )}
        </aside>
      )}
    </div>
  );
}
