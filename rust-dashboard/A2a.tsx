import { useEffect, useState } from "react";
import {
  A2A_TASK_STATES,
  cancelA2aTask,
  getA2aStatus,
  listA2aTasks,
  setA2aEnabled,
  type A2aStatus,
  type A2aTask,
  type A2aTaskPage,
} from "./api/a2a";

const inputClass = "rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";
const PAGE_SIZE = 25;

function when(value: string | null | undefined): string {
  return value ? new Date(value).toLocaleString() : "-";
}

function artifactText(task: A2aTask): string {
  return task.artifacts
    .map((artifact) =>
      typeof artifact.content === "string" ? artifact.content : JSON.stringify(artifact.content)
    )
    .join("\n");
}

function prompt(task: A2aTask): string {
  const messages = task.input.messages ?? [];
  return messages.length ? messages[messages.length - 1].content : "";
}

export default function A2a() {
  const [status, setStatus] = useState<A2aStatus | null>(null);
  const [page, setPage] = useState<A2aTaskPage | null>(null);
  const [stateFilter, setStateFilter] = useState("");
  const [offset, setOffset] = useState(0);
  const [selected, setSelected] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void getA2aStatus(controller.signal)
      .then(setStatus)
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load the A2A status");
      });
    void listA2aTasks({ state: stateFilter, offset, limit: PAGE_SIZE }, controller.signal)
      .then(setPage)
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load A2A tasks");
      });
    return () => controller.abort();
  }, [stateFilter, offset, revision]);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      await action();
      setRevision((value) => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed");
    } finally {
      setBusy(false);
    }
  };

  const detail = page?.tasks.find((task) => task.id === selected) ?? null;
  const total = page?.total ?? 0;

  return (
    <div className="flex flex-col gap-6">
      <header>
        <h1 className="text-xl font-semibold text-text-main">A2A</h1>
        <p className="text-sm text-text-muted">
          The agent-to-agent endpoint. Other agents discover the gateway through its Agent Card
          and send JSON-RPC tasks to <code>/a2a</code> with a client key; each task runs as that
          key, so its policy, budget and usage apply.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}

      {status && (
        <section className="flex flex-col gap-3">
          <div className="flex items-center gap-3">
            <h2 className="font-medium text-text-main">
              Endpoint {status.enabled ? "on" : "off"}
            </h2>
            <button
              className={buttonClass}
              disabled={busy}
              onClick={() => void run(() => setA2aEnabled(!status.enabled))}
            >
              {status.enabled ? "Turn off" : "Turn on"}
            </button>
            <button className={buttonClass} onClick={() => setRevision((value) => value + 1)}>
              Refresh
            </button>
          </div>
          {status.agent && (
            <p className="text-sm text-text-muted">
              {status.agent.name} {status.agent.version}, served at{" "}
              <code className="break-all">{status.agent.url}</code>. Cards:{" "}
              <code>/.well-known/agent.json</code> (A2A 0.3) and{" "}
              <code>/.well-known/agent-card.json</code> (A2A 1.0).
            </p>
          )}
          <p className="text-sm text-text-muted">
            {A2A_TASK_STATES.map((state) => `${state}: ${status.tasks.counts[state] ?? 0}`).join(
              ", "
            )}
            {` | open streams: ${status.tasks.activeStreams} | last task: ${when(status.tasks.lastTaskAt)}`}
          </p>
          {status.skills.length > 0 && (
            <ul className="list-disc pl-5 text-sm">
              {status.skills.map((skill) => (
                <li key={skill.id}>
                  <span className="font-medium">{skill.name}</span> (<code>{skill.id}</code>):{" "}
                  {skill.description}
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      <section className="flex flex-col gap-3">
        <div className="flex items-center gap-3">
          <h2 className="font-medium text-text-main">Tasks ({total})</h2>
          <select
            className={inputClass}
            value={stateFilter}
            onChange={(event) => {
              setStateFilter(event.target.value);
              setOffset(0);
            }}
          >
            <option value="">All states</option>
            {A2A_TASK_STATES.map((state) => (
              <option key={state} value={state}>
                {state}
              </option>
            ))}
          </select>
        </div>
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Created</th>
              <th>Skill</th>
              <th>State</th>
              <th>Client key</th>
              <th>Prompt</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {(page?.tasks ?? []).map((task) => (
              <tr key={task.id} className="align-top">
                <td>{when(task.createdAt)}</td>
                <td>{task.skill}</td>
                <td>{task.state}</td>
                <td className="break-all">{task.owner ?? "-"}</td>
                <td className="w-1/3 break-words">{prompt(task)}</td>
                <td className="flex gap-2">
                  <button
                    className={buttonClass}
                    onClick={() => setSelected(selected === task.id ? null : task.id)}
                  >
                    {selected === task.id ? "Hide" : "Details"}
                  </button>
                  {(task.state === "submitted" || task.state === "working") && (
                    <button
                      className={buttonClass}
                      disabled={busy}
                      onClick={() => void run(() => cancelA2aTask(task.id))}
                    >
                      Cancel
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {total > PAGE_SIZE && (
          <div className="flex items-center gap-3 text-sm">
            <button
              className={buttonClass}
              disabled={offset === 0}
              onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}
            >
              Previous
            </button>
            <span>
              {offset + 1}-{Math.min(offset + PAGE_SIZE, total)} of {total}
            </span>
            <button
              className={buttonClass}
              disabled={offset + PAGE_SIZE >= total}
              onClick={() => setOffset(offset + PAGE_SIZE)}
            >
              Next
            </button>
          </div>
        )}
      </section>

      {detail && (
        <section className="flex flex-col gap-2 text-sm">
          <h2 className="font-medium text-text-main">Task {detail.id}</h2>
          <p className="text-text-muted">
            Expires {when(detail.expiresAt)}, updated {when(detail.updatedAt)}
          </p>
          <ol className="list-decimal pl-5">
            {detail.events.map((event, index) => (
              <li key={`${event.timestamp}-${index}`}>
                {when(event.timestamp)}: {event.state}
                {event.message ? ` (${event.message})` : ""}
              </li>
            ))}
          </ol>
          <pre className="whitespace-pre-wrap rounded border border-border p-2">
            {artifactText(detail) || "No artifacts."}
          </pre>
          {Object.keys(detail.metadata).length > 0 && (
            <pre className="whitespace-pre-wrap rounded border border-border p-2">
              {JSON.stringify(detail.metadata, null, 2)}
            </pre>
          )}
        </section>
      )}
    </div>
  );
}
