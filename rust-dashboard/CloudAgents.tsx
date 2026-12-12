import { useDashboardDialogs } from "./DashboardDialogs";
import { useEffect, useState } from "react";
import {
  CLOUD_AGENT_PROVIDERS,
  cloudAgentHealth,
  cloudAgentTaskAction,
  createCloudAgentTask,
  deleteCloudAgentTask,
  getCloudAgentTask,
  listCloudAgentCredentials,
  listCloudAgentTasks,
  saveCloudAgentCredential,
  type CloudAgentCredential,
  type CloudAgentHealth,
  type CloudAgentTask,
} from "./api/cloudAgents";
import {
  Button,
  DataTable,
  FieldLabel,
  PageTitle,
  SectionTitle,
  SelectField,
  Surface,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";

const emptyTask = {
  providerId: "jules",
  prompt: "",
  repoName: "",
  repoUrl: "",
  branch: "",
  autoCreatePr: false,
  planApprovalRequired: false,
};
const emptyKey = { providerId: "jules", apiKey: "", baseUrl: "" };

export default function CloudAgents() {
  const { askConfirmation } = useDashboardDialogs();
  const [tasks, setTasks] = useState<CloudAgentTask[]>([]);
  const [credentials, setCredentials] = useState<CloudAgentCredential[]>([]);
  const [health, setHealth] = useState<CloudAgentHealth[] | null>(null);
  const [detail, setDetail] = useState<CloudAgentTask | null>(null);
  const [task, setTask] = useState(emptyTask);
  const [key, setKey] = useState(emptyKey);
  const [message, setMessage] = useState("");
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void Promise.all([listCloudAgentTasks(controller.signal), listCloudAgentCredentials()])
      .then(([nextTasks, nextCredentials]) => {
        setTasks(nextTasks);
        setCredentials(nextCredentials);
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load cloud agents");
      });
    return () => controller.abort();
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

  const open = (id: string) =>
    run(async () => setDetail(await getCloudAgentTask(id)), "Status synced.");

  const create = () =>
    run(async () => {
      await createCloudAgentTask({
        providerId: task.providerId,
        prompt: task.prompt,
        source: {
          repoName: task.repoName,
          repoUrl: task.repoUrl,
          ...(task.branch.trim() ? { branch: task.branch.trim() } : {}),
        },
        options: {
          autoCreatePr: task.autoCreatePr,
          planApprovalRequired: task.planApprovalRequired,
        },
      });
      setTask(emptyTask);
    }, "Task created.");

  const saveKey = () =>
    run(async () => {
      await saveCloudAgentCredential({
        providerId: key.providerId,
        apiKey: key.apiKey,
        ...(key.baseUrl.trim() ? { baseUrl: key.baseUrl.trim() } : {}),
      });
      setKey(emptyKey);
    }, "Key saved.");

  const providerSelect = (value: string, onChange: (value: string) => void) => (
    <SelectField value={value} onChange={(event) => onChange(event.target.value)}>
      {CLOUD_AGENT_PROVIDERS.map((provider) => (
        <option key={provider.id} value={provider.id}>
          {provider.name}
        </option>
      ))}
    </SelectField>
  );

  return (
    <div className="flex flex-col gap-6">
      <header>
        <PageTitle className="text-foreground">Cloud agents</PageTitle>
        <p className="text-sm text-ink-muted">
          Remote coding agents (Jules, Devin, Codex Cloud, Cursor Cloud) driven with stored API
          keys. Keys are encrypted at rest and only shown masked; opening a task syncs its status.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}
      {notice && <p className="text-sm text-feedback-success-foreground">{notice}</p>}

      <section className="flex flex-col gap-3">
        <div className="flex items-center gap-3">
          <SectionTitle className="text-foreground">Tasks ({tasks.length})</SectionTitle>
          <Button variant="secondary" type="submit"
            disabled={busy}
            onClick={() => void run(async () => setHealth(await cloudAgentHealth()), "")}
          >
            Check providers
          </Button>
        </div>
        {health && (
          <ul className="text-sm">
            {health.map((provider) => (
              <li key={provider.id}>
                {provider.name}:{" "}
                {provider.connected ? `connected (${provider.latencyMs} ms)` : provider.error}
              </li>
            ))}
          </ul>
        )}
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Task</TableHeading>
              <TableHeading>Provider</TableHeading>
              <TableHeading>Status</TableHeading>
              <TableHeading>Repository</TableHeading>
              <TableHeading>Result</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {tasks.map((row) => (
              <TableRow key={row.id} className="align-top">
                <TableCell className="break-all">{row.prompt}</TableCell>
                <TableCell>{row.providerId}</TableCell>
                <TableCell>{row.status}</TableCell>
                <TableCell className="break-all">{row.source.repoUrl ?? ""}</TableCell>
                <TableCell className="break-all">{row.error ?? row.result?.prUrl ?? ""}</TableCell>
                <TableCell className="flex gap-2">
                  <Button variant="secondary" type="submit" disabled={busy} onClick={() => void open(row.id)}>
                    Open
                  </Button>
                  <Button variant="secondary" type="submit"
                    disabled={busy}
                    onClick={async () => {
                      if (await askConfirmation("Delete this task?"))
                        void run(() => deleteCloudAgentTask(row.id), "Task deleted.");
                    }}
                  >
                    Delete
                  </Button>
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
        {detail && (
          <Surface className="flex flex-col gap-2 p-3 text-sm">
            <div className="flex items-center gap-2">
              <SectionTitle as="h3" className="text-foreground">
                {detail.providerId} · {detail.status}
              </SectionTitle>
              <Button variant="secondary" type="submit"
                disabled={busy}
                onClick={() =>
                  void run(() => cloudAgentTaskAction(detail.id, { action: "approve" }), "Approved.")
                }
              >
                Approve plan
              </Button>
              <Button variant="secondary" type="submit"
                disabled={busy}
                onClick={() =>
                  void run(() => cloudAgentTaskAction(detail.id, { action: "cancel" }), "Cancelled.")
                }
              >
                Cancel
              </Button>
              <Button variant="secondary" type="submit" onClick={() => setDetail(null)}>
                Close
              </Button>
            </div>
            <ul>
              {detail.activities.map((activity) => (
                <li key={activity.id}>
                  <span className="text-ink-muted">{activity.type}</span> {activity.content}
                </li>
              ))}
            </ul>
            <div className="flex gap-2">
              <TextInput
                placeholder="Follow-up message"
                value={message}
                onChange={(event) => setMessage(event.target.value)}
              />
              <Button variant="secondary" type="submit"
                disabled={busy || !message}
                onClick={() =>
                  void run(async () => {
                    await cloudAgentTaskAction(detail.id, { action: "message", message });
                    setMessage("");
                    setDetail(await getCloudAgentTask(detail.id));
                  }, "Message sent.")
                }
              >
                Send
              </Button>
            </div>
          </Surface>
        )}
      </section>

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">New task</SectionTitle>
        <div className="grid gap-3 md:grid-cols-3">
          {providerSelect(task.providerId, (providerId) => setTask({ ...task, providerId }))}
          <TextInput
            placeholder="Repository name"
            value={task.repoName}
            onChange={(event) => setTask({ ...task, repoName: event.target.value })}
          />
          <TextInput
            placeholder="https://github.com/org/repo"
            value={task.repoUrl}
            onChange={(event) => setTask({ ...task, repoUrl: event.target.value })}
          />
          <TextInput
            placeholder="Branch (optional)"
            value={task.branch}
            onChange={(event) => setTask({ ...task, branch: event.target.value })}
          />
          <FieldLabel className="flex items-center gap-2 text-sm">
            <TextInput
              type="checkbox"
              checked={task.autoCreatePr}
              onChange={(event) => setTask({ ...task, autoCreatePr: event.target.checked })}
            />
            Open a pull request
          </FieldLabel>
          <FieldLabel className="flex items-center gap-2 text-sm">
            <TextInput
              type="checkbox"
              checked={task.planApprovalRequired}
              onChange={(event) => setTask({ ...task, planApprovalRequired: event.target.checked })}
            />
            Require plan approval
          </FieldLabel>
        </div>
        <TextArea
          rows={3}
          placeholder="What should the agent do?"
          value={task.prompt}
          onChange={(event) => setTask({ ...task, prompt: event.target.value })}
        />
        <div>
          <Button variant="secondary" type="submit"
            disabled={busy || !task.prompt || !task.repoName || !task.repoUrl}
            onClick={() => void create()}
          >
            Create task
          </Button>
        </div>
      </section>

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">API keys</SectionTitle>
        <ul className="text-sm">
          {credentials.map((credential) => (
            <li key={credential.providerId}>
              {credential.providerId}: <code>{credential.apiKey}</code>
              {credential.baseUrl && <span className="ml-2 text-ink-muted">{credential.baseUrl}</span>}
            </li>
          ))}
        </ul>
        <div className="grid gap-3 md:grid-cols-3">
          {providerSelect(key.providerId, (providerId) => setKey({ ...key, providerId }))}
          <TextInput
            type="password"
            placeholder="API key"
            value={key.apiKey}
            onChange={(event) => setKey({ ...key, apiKey: event.target.value })}
          />
          <TextInput
            placeholder="Base URL (Cursor only, optional)"
            value={key.baseUrl}
            onChange={(event) => setKey({ ...key, baseUrl: event.target.value })}
          />
        </div>
        <div>
          <Button variant="secondary" type="submit" disabled={busy || !key.apiKey} onClick={() => void saveKey()}>
            Save key
          </Button>
        </div>
      </section>
    </div>
  );
}
