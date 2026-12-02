import { useEffect, useState } from "react";
import {
  askFaro,
  cancelConductorTask,
  createConductorTask,
  getConductorTask,
  getFleet,
  type ConductorTaskDetail,
  type FaroAnswer,
  type FleetSnapshot,
} from "./api/conductor";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";

const emptyDraft = { repoUrl: "", prompt: "", baseRef: "", mode: "", cli: "", model: "" };

const POLL_MS = 5_000;

export default function Conductor() {
  const [fleet, setFleet] = useState<FleetSnapshot | null>(null);
  const [revision, setRevision] = useState(0);
  const [detail, setDetail] = useState<ConductorTaskDetail | null>(null);
  const [draft, setDraft] = useState(emptyDraft);
  const [question, setQuestion] = useState("");
  const [answer, setAnswer] = useState<FaroAnswer | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    const load = () =>
      void getFleet(controller.signal)
        .then(setFleet)
        .catch((cause) => {
          if (!controller.signal.aborted)
            setError(cause instanceof Error ? cause.message : "Cannot load the Conductor fleet");
        });
    load();
    const timer = setInterval(load, POLL_MS);
    return () => {
      controller.abort();
      clearInterval(timer);
    };
  }, [revision]);

  const run = async (action: () => Promise<void>, done: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
      setNotice(done);
      setRevision((value) => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed");
    } finally {
      setBusy(false);
    }
  };

  const optional = (value: string) => value.trim() || undefined;

  const create = () =>
    run(async () => {
      const id = await createConductorTask({
        repoUrl: draft.repoUrl,
        prompt: draft.prompt,
        baseRef: optional(draft.baseRef),
        mode: optional(draft.mode),
        cli: optional(draft.cli),
        model: optional(draft.model),
      });
      setDraft(emptyDraft);
      setNotice(`Task ${id} created.`);
    }, "Task created.");

  const field = (key: keyof typeof emptyDraft, label: string, placeholder = "") => (
    <label className="flex flex-col gap-1 text-sm">
      {label}
      <input
        className={inputClass}
        placeholder={placeholder}
        value={draft[key]}
        onChange={(event) => setDraft({ ...draft, [key]: event.target.value })}
      />
    </label>
  );

  return (
    <div className="flex flex-col gap-6">
      <header>
        <h1 className="text-xl font-semibold text-text-main">Conductor</h1>
        <p className="text-sm text-text-muted">
          The OmniConductor fleet (<code>CONDUCTOR_HUB_URL</code>). Hub tasks are mirrored into the
          A2A task list as <code>conductor</code> tasks, and fleet CLIs are advertised on the Agent
          Cards. Hub tokens stay on the server.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}
      {notice && <p className="text-sm text-green-600">{notice}</p>}
      {fleet?.offline && (
        <p className="text-sm text-text-muted">The hub is not configured or is offline.</p>
      )}

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">Runners ({fleet?.runners.length ?? 0})</h2>
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Runner</th>
              <th>CLIs</th>
              <th>State</th>
            </tr>
          </thead>
          <tbody>
            {(fleet?.runners ?? []).map((runner) => (
              <tr key={runner.id}>
                <td>
                  {runner.name} <code className="text-text-muted">{runner.id}</code>
                </td>
                <td>{runner.clis.join(", ")}</td>
                <td>{runner.online ? (runner.draining ? "draining" : "online") : "offline"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">Tasks ({fleet?.tasks.length ?? 0})</h2>
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Task</th>
              <th>Status</th>
              <th>Mode</th>
              <th>Repository</th>
              <th>Runner</th>
              <th>Result</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {(fleet?.tasks ?? []).map((task) => (
              <tr key={task.id} className="align-top">
                <td>
                  <code>{task.id}</code>
                </td>
                <td>{task.status}</td>
                <td>{task.mode}</td>
                <td className="break-all">{task.repo ?? ""}</td>
                <td>{task.runner ?? ""}</td>
                <td className="break-all">
                  {task.error ?? task.summary ?? ""}
                  {task.branch && <code className="ml-2 text-text-muted">{task.branch}</code>}
                </td>
                <td className="flex gap-2">
                  <button
                    className={buttonClass}
                    disabled={busy}
                    onClick={() =>
                      void run(async () => setDetail(await getConductorTask(task.id)), "")
                    }
                  >
                    Details
                  </button>
                  <button
                    className={buttonClass}
                    disabled={busy}
                    onClick={() => {
                      if (window.confirm(`Cancel Conductor task ${task.id}?`))
                        void run(() => cancelConductorTask(task.id), "Cancellation requested.");
                    }}
                  >
                    Cancel
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {detail && (
          <div className="flex flex-col gap-2 rounded border border-border p-3 text-sm">
            <div className="flex items-center gap-3">
              <h3 className="font-medium text-text-main">
                Task <code>{detail.id}</code>
              </h3>
              <button className={buttonClass} onClick={() => setDetail(null)}>
                Close
              </button>
            </div>
            <pre className="whitespace-pre-wrap break-all">{JSON.stringify(detail, null, 2)}</pre>
          </div>
        )}
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">New task</h2>
        <div className="grid gap-3 md:grid-cols-3">
          {field("repoUrl", "Repository URL", "https://github.com/org/repo")}
          {field("baseRef", "Base ref (default main)")}
          {field("mode", "Mode (default solo)")}
          {field("cli", "CLI profile (optional)")}
          {field("model", "Model (optional)")}
        </div>
        <label className="flex flex-col gap-1 text-sm">
          Prompt
          <textarea
            className={inputClass}
            rows={3}
            value={draft.prompt}
            onChange={(event) => setDraft({ ...draft, prompt: event.target.value })}
          />
        </label>
        <div>
          <button
            className={buttonClass}
            disabled={busy || !draft.repoUrl || !draft.prompt}
            onClick={() => void create()}
          >
            Create task
          </button>
        </div>
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">Ask Faro</h2>
        <textarea
          className={inputClass}
          rows={2}
          maxLength={4000}
          value={question}
          onChange={(event) => setQuestion(event.target.value)}
        />
        <div className="flex gap-2">
          <button
            className={buttonClass}
            disabled={busy || !question.trim()}
            onClick={() => void run(async () => setAnswer(await askFaro(question)), "")}
          >
            Ask
          </button>
          {answer?.pending != null && (
            <>
              <button
                className={buttonClass}
                disabled={busy}
                onClick={() => void run(async () => setAnswer(await askFaro("sim")), "")}
              >
                Confirm
              </button>
              <button
                className={buttonClass}
                disabled={busy}
                onClick={() => void run(async () => setAnswer(await askFaro("não")), "")}
              >
                Decline
              </button>
            </>
          )}
        </div>
        {answer && <p className="whitespace-pre-wrap text-sm text-text-main">{answer.text}</p>}
      </section>
    </div>
  );
}
