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

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";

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
    <select className={inputClass} value={value} onChange={(event) => onChange(event.target.value)}>
      {CLOUD_AGENT_PROVIDERS.map((provider) => (
        <option key={provider.id} value={provider.id}>
          {provider.name}
        </option>
      ))}
    </select>
  );

  return (
    <div className="flex flex-col gap-6">
      <header>
        <h1 className="text-xl font-semibold text-text-main">Cloud agents</h1>
        <p className="text-sm text-text-muted">
          Remote coding agents (Jules, Devin, Codex Cloud, Cursor Cloud) driven with stored API
          keys. Keys are encrypted at rest and only shown masked; opening a task syncs its status.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}
      {notice && <p className="text-sm text-green-600">{notice}</p>}

      <section className="flex flex-col gap-3">
        <div className="flex items-center gap-3">
          <h2 className="font-medium text-text-main">Tasks ({tasks.length})</h2>
          <button
            className={buttonClass}
            disabled={busy}
            onClick={() => void run(async () => setHealth(await cloudAgentHealth()), "")}
          >
            Check providers
          </button>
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
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Task</th>
              <th>Provider</th>
              <th>Status</th>
              <th>Repository</th>
              <th>Result</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {tasks.map((row) => (
              <tr key={row.id} className="align-top">
                <td className="break-all">{row.prompt}</td>
                <td>{row.providerId}</td>
                <td>{row.status}</td>
                <td className="break-all">{row.source.repoUrl ?? ""}</td>
                <td className="break-all">{row.error ?? row.result?.prUrl ?? ""}</td>
                <td className="flex gap-2">
                  <button className={buttonClass} disabled={busy} onClick={() => void open(row.id)}>
                    Open
                  </button>
                  <button
                    className={buttonClass}
                    disabled={busy}
                    onClick={() => {
                      if (window.confirm("Delete this task?"))
                        void run(() => deleteCloudAgentTask(row.id), "Task deleted.");
                    }}
                  >
                    Delete
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {detail && (
          <div className="flex flex-col gap-2 rounded border border-border p-3 text-sm">
            <div className="flex items-center gap-2">
              <h3 className="font-medium text-text-main">
                {detail.providerId} · {detail.status}
              </h3>
              <button
                className={buttonClass}
                disabled={busy}
                onClick={() =>
                  void run(() => cloudAgentTaskAction(detail.id, { action: "approve" }), "Approved.")
                }
              >
                Approve plan
              </button>
              <button
                className={buttonClass}
                disabled={busy}
                onClick={() =>
                  void run(() => cloudAgentTaskAction(detail.id, { action: "cancel" }), "Cancelled.")
                }
              >
                Cancel
              </button>
              <button className={buttonClass} onClick={() => setDetail(null)}>
                Close
              </button>
            </div>
            <ul>
              {detail.activities.map((activity) => (
                <li key={activity.id}>
                  <span className="text-text-muted">{activity.type}</span> {activity.content}
                </li>
              ))}
            </ul>
            <div className="flex gap-2">
              <input
                className={inputClass}
                placeholder="Follow-up message"
                value={message}
                onChange={(event) => setMessage(event.target.value)}
              />
              <button
                className={buttonClass}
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
              </button>
            </div>
          </div>
        )}
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">New task</h2>
        <div className="grid gap-3 md:grid-cols-3">
          {providerSelect(task.providerId, (providerId) => setTask({ ...task, providerId }))}
          <input
            className={inputClass}
            placeholder="Repository name"
            value={task.repoName}
            onChange={(event) => setTask({ ...task, repoName: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="https://github.com/org/repo"
            value={task.repoUrl}
            onChange={(event) => setTask({ ...task, repoUrl: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="Branch (optional)"
            value={task.branch}
            onChange={(event) => setTask({ ...task, branch: event.target.value })}
          />
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={task.autoCreatePr}
              onChange={(event) => setTask({ ...task, autoCreatePr: event.target.checked })}
            />
            Open a pull request
          </label>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={task.planApprovalRequired}
              onChange={(event) => setTask({ ...task, planApprovalRequired: event.target.checked })}
            />
            Require plan approval
          </label>
        </div>
        <textarea
          className={inputClass}
          rows={3}
          placeholder="What should the agent do?"
          value={task.prompt}
          onChange={(event) => setTask({ ...task, prompt: event.target.value })}
        />
        <div>
          <button
            className={buttonClass}
            disabled={busy || !task.prompt || !task.repoName || !task.repoUrl}
            onClick={() => void create()}
          >
            Create task
          </button>
        </div>
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">API keys</h2>
        <ul className="text-sm">
          {credentials.map((credential) => (
            <li key={credential.providerId}>
              {credential.providerId}: <code>{credential.apiKey}</code>
              {credential.baseUrl && <span className="ml-2 text-text-muted">{credential.baseUrl}</span>}
            </li>
          ))}
        </ul>
        <div className="grid gap-3 md:grid-cols-3">
          {providerSelect(key.providerId, (providerId) => setKey({ ...key, providerId }))}
          <input
            className={inputClass}
            type="password"
            placeholder="API key"
            value={key.apiKey}
            onChange={(event) => setKey({ ...key, apiKey: event.target.value })}
          />
          <input
            className={inputClass}
            placeholder="Base URL (Cursor only, optional)"
            value={key.baseUrl}
            onChange={(event) => setKey({ ...key, baseUrl: event.target.value })}
          />
        </div>
        <div>
          <button className={buttonClass} disabled={busy || !key.apiKey} onClick={() => void saveKey()}>
            Save key
          </button>
        </div>
      </section>
    </div>
  );
}
