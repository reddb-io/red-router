import { useDashboardDialogs } from "./DashboardDialogs";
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
import {
  Button,
  DataTable,
  FieldLabel,
  PageTitle,
  SectionTitle,
  Surface,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";

const emptyDraft = { repoUrl: "", prompt: "", baseRef: "", mode: "", cli: "", model: "" };

const POLL_MS = 5_000;

export default function Conductor() {
  const { askConfirmation } = useDashboardDialogs();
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
    <FieldLabel className="flex flex-col gap-1 text-sm">
      {label}
      <TextInput
        placeholder={placeholder}
        value={draft[key]}
        onChange={(event) => setDraft({ ...draft, [key]: event.target.value })}
      />
    </FieldLabel>
  );

  return (
    <div className="flex flex-col gap-6">
      <header>
        <PageTitle className="text-foreground">Conductor</PageTitle>
        <p className="text-sm text-ink-muted">
          The OmniConductor fleet (<code>CONDUCTOR_HUB_URL</code>). Hub tasks are mirrored into the
          A2A task list as <code>conductor</code> tasks, and fleet CLIs are advertised on the Agent
          Cards. Hub tokens stay on the server.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}
      {notice && <p className="text-sm text-feedback-success-foreground">{notice}</p>}
      {fleet?.offline && (
        <p className="text-sm text-ink-muted">The hub is not configured or is offline.</p>
      )}

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">Runners ({fleet?.runners.length ?? 0})</SectionTitle>
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Runner</TableHeading>
              <TableHeading>CLIs</TableHeading>
              <TableHeading>State</TableHeading>
            </TableRow>
          </TableHeader>
          <tbody>
            {(fleet?.runners ?? []).map((runner) => (
              <TableRow key={runner.id}>
                <TableCell>
                  {runner.name} <code className="text-ink-muted">{runner.id}</code>
                </TableCell>
                <TableCell>{runner.clis.join(", ")}</TableCell>
                <TableCell>{runner.online ? (runner.draining ? "draining" : "online") : "offline"}</TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
      </section>

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">Tasks ({fleet?.tasks.length ?? 0})</SectionTitle>
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Task</TableHeading>
              <TableHeading>Status</TableHeading>
              <TableHeading>Mode</TableHeading>
              <TableHeading>Repository</TableHeading>
              <TableHeading>Runner</TableHeading>
              <TableHeading>Result</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {(fleet?.tasks ?? []).map((task) => (
              <TableRow key={task.id} className="align-top">
                <TableCell>
                  <code>{task.id}</code>
                </TableCell>
                <TableCell>{task.status}</TableCell>
                <TableCell>{task.mode}</TableCell>
                <TableCell className="break-all">{task.repo ?? ""}</TableCell>
                <TableCell>{task.runner ?? ""}</TableCell>
                <TableCell className="break-all">
                  {task.error ?? task.summary ?? ""}
                  {task.branch && <code className="ml-2 text-ink-muted">{task.branch}</code>}
                </TableCell>
                <TableCell className="flex gap-2">
                  <Button variant="secondary" type="submit"
                    disabled={busy}
                    onClick={() =>
                      void run(async () => setDetail(await getConductorTask(task.id)), "")
                    }
                  >
                    Details
                  </Button>
                  <Button variant="secondary" type="submit"
                    disabled={busy}
                    onClick={async () => {
                      if (await askConfirmation(`Cancel Conductor task ${task.id}?`))
                        void run(() => cancelConductorTask(task.id), "Cancellation requested.");
                    }}
                  >
                    Cancel
                  </Button>
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
        {detail && (
          <Surface className="flex flex-col gap-2 p-3 text-sm">
            <div className="flex items-center gap-3">
              <SectionTitle as="h3" className="text-foreground">
                Task <code>{detail.id}</code>
              </SectionTitle>
              <Button variant="secondary" type="submit" onClick={() => setDetail(null)}>
                Close
              </Button>
            </div>
            <pre className="whitespace-pre-wrap break-all">{JSON.stringify(detail, null, 2)}</pre>
          </Surface>
        )}
      </section>

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">New task</SectionTitle>
        <div className="grid gap-3 md:grid-cols-3">
          {field("repoUrl", "Repository URL", "https://github.com/org/repo")}
          {field("baseRef", "Base ref (default main)")}
          {field("mode", "Mode (default solo)")}
          {field("cli", "CLI profile (optional)")}
          {field("model", "Model (optional)")}
        </div>
        <FieldLabel className="flex flex-col gap-1 text-sm">
          Prompt
          <TextArea
            rows={3}
            value={draft.prompt}
            onChange={(event) => setDraft({ ...draft, prompt: event.target.value })}
          />
        </FieldLabel>
        <div>
          <Button variant="secondary" type="submit"
            disabled={busy || !draft.repoUrl || !draft.prompt}
            onClick={() => void create()}
          >
            Create task
          </Button>
        </div>
      </section>

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">Ask Faro</SectionTitle>
        <TextArea
          rows={2}
          maxLength={4000}
          value={question}
          onChange={(event) => setQuestion(event.target.value)}
        />
        <div className="flex gap-2">
          <Button variant="secondary" type="submit"
            disabled={busy || !question.trim()}
            onClick={() => void run(async () => setAnswer(await askFaro(question)), "")}
          >
            Ask
          </Button>
          {answer?.pending != null && (
            <>
              <Button variant="secondary" type="submit"
                disabled={busy}
                onClick={() => void run(async () => setAnswer(await askFaro("sim")), "")}
              >
                Confirm
              </Button>
              <Button variant="secondary" type="submit"
                disabled={busy}
                onClick={() => void run(async () => setAnswer(await askFaro("não")), "")}
              >
                Decline
              </Button>
            </>
          )}
        </div>
        {answer && <p className="whitespace-pre-wrap text-sm text-foreground">{answer.text}</p>}
      </section>
    </div>
  );
}
