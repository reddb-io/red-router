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
import {
  Button,
  DataTable,
  PageTitle,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
} from "./components";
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
        <PageTitle className="text-foreground">A2A</PageTitle>
        <p className="text-sm text-ink-muted">
          The agent-to-agent endpoint. Other agents discover the gateway through its Agent Card
          and send JSON-RPC tasks to <code>/a2a</code> with a client key; each task runs as that
          key, so its policy, budget and usage apply.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}

      {status && (
        <section className="flex flex-col gap-3">
          <div className="flex items-center gap-3">
            <SectionTitle className="text-foreground">
              Endpoint {status.enabled ? "on" : "off"}
            </SectionTitle>
            <Button variant="secondary" type="submit"
              disabled={busy}
              onClick={() => void run(() => setA2aEnabled(!status.enabled))}
            >
              {status.enabled ? "Turn off" : "Turn on"}
            </Button>
            <Button variant="secondary" type="submit" onClick={() => setRevision((value) => value + 1)}>
              Refresh
            </Button>
          </div>
          {status.agent && (
            <p className="text-sm text-ink-muted">
              {status.agent.name} {status.agent.version}, served at{" "}
              <code className="break-all">{status.agent.url}</code>. Cards:{" "}
              <code>/.well-known/agent.json</code> (A2A 0.3) and{" "}
              <code>/.well-known/agent-card.json</code> (A2A 1.0).
            </p>
          )}
          <p className="text-sm text-ink-muted">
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
          <SectionTitle className="text-foreground">Tasks ({total})</SectionTitle>
          <SelectField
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
          </SelectField>
        </div>
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Created</TableHeading>
              <TableHeading>Skill</TableHeading>
              <TableHeading>State</TableHeading>
              <TableHeading>Client key</TableHeading>
              <TableHeading>Prompt</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {(page?.tasks ?? []).map((task) => (
              <TableRow key={task.id} className="align-top">
                <TableCell>{when(task.createdAt)}</TableCell>
                <TableCell>{task.skill}</TableCell>
                <TableCell>{task.state}</TableCell>
                <TableCell className="break-all">{task.owner ?? "-"}</TableCell>
                <TableCell className="w-1/3 break-words">{prompt(task)}</TableCell>
                <TableCell className="flex gap-2">
                  <Button variant="secondary" type="submit"
                    onClick={() => setSelected(selected === task.id ? null : task.id)}
                  >
                    {selected === task.id ? "Hide" : "Details"}
                  </Button>
                  {(task.state === "submitted" || task.state === "working") && (
                    <Button variant="secondary" type="submit"
                      disabled={busy}
                      onClick={() => void run(() => cancelA2aTask(task.id))}
                    >
                      Cancel
                    </Button>
                  )}
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
        {total > PAGE_SIZE && (
          <div className="flex items-center gap-3 text-sm">
            <Button variant="secondary" type="submit"
              disabled={offset === 0}
              onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}
            >
              Previous
            </Button>
            <span>
              {offset + 1}-{Math.min(offset + PAGE_SIZE, total)} of {total}
            </span>
            <Button variant="secondary" type="submit"
              disabled={offset + PAGE_SIZE >= total}
              onClick={() => setOffset(offset + PAGE_SIZE)}
            >
              Next
            </Button>
          </div>
        )}
      </section>

      {detail && (
        <section className="flex flex-col gap-2 text-sm">
          <SectionTitle className="text-foreground">Task {detail.id}</SectionTitle>
          <p className="text-ink-muted">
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
          <pre className="whitespace-pre-wrap rounded border border-elevation-base-border p-2">
            {artifactText(detail) || "No artifacts."}
          </pre>
          {Object.keys(detail.metadata).length > 0 && (
            <pre className="whitespace-pre-wrap rounded border border-elevation-base-border p-2">
              {JSON.stringify(detail.metadata, null, 2)}
            </pre>
          )}
        </section>
      )}
    </div>
  );
}
