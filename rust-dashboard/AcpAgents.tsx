import { useEffect, useState } from "react";
import {
  addAcpAgent,
  listAcpAgents,
  refreshAcpAgents,
  removeAcpAgent,
  type AcpAgentListing,
} from "./api/acpAgents";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";

const emptyDraft = {
  id: "",
  name: "",
  binary: "",
  versionCommand: "",
  providerAlias: "",
  spawnArgs: "",
  protocol: "stdio" as "stdio" | "http",
};

export default function AcpAgents() {
  const [listing, setListing] = useState<AcpAgentListing | null>(null);
  const [draft, setDraft] = useState(emptyDraft);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void listAcpAgents(controller.signal)
      .then(setListing)
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load ACP agents");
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

  const add = () =>
    run(async () => {
      await addAcpAgent({
        id: draft.id,
        name: draft.name,
        binary: draft.binary,
        versionCommand: draft.versionCommand,
        providerAlias: draft.providerAlias || undefined,
        spawnArgs: draft.spawnArgs
          .split(" ")
          .map((arg) => arg.trim())
          .filter(Boolean),
        protocol: draft.protocol,
      });
      setDraft(emptyDraft);
    }, "Agent added.");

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
        <h1 className="text-xl font-semibold text-text-main">ACP agents</h1>
        <p className="text-sm text-text-muted">
          CLI agents found on the gateway host. Each agent&apos;s version command runs directly (no
          shell) with a five-second limit; results are cached for a minute. A custom agent&apos;s
          command must run its own binary with at most one version flag.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}
      {notice && <p className="text-sm text-green-600">{notice}</p>}

      <section className="flex flex-col gap-3">
        <div className="flex items-center gap-3">
          <h2 className="font-medium text-text-main">
            Agents
            {listing &&
              ` (${listing.summary.installed} of ${listing.summary.total} installed, ${listing.summary.custom} custom)`}
          </h2>
          <button
            className={buttonClass}
            disabled={busy}
            onClick={() => void run(refreshAcpAgents, "Agents detected again.")}
          >
            Detect again
          </button>
        </div>
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Agent</th>
              <th>Binary</th>
              <th>Version</th>
              <th>Provider</th>
              <th>Protocol</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {(listing?.agents ?? []).map((agent) => (
              <tr key={`${agent.isCustom ? "custom" : "built-in"}-${agent.id}`} className="align-top">
                <td>
                  {agent.name} <code className="text-text-muted">{agent.id}</code>
                  {agent.isCustom && <span className="ml-2 text-xs text-text-muted">custom</span>}
                </td>
                <td className="break-all">
                  <code>{agent.versionCommand}</code>
                </td>
                <td>{agent.installed ? agent.version || "installed" : "not found"}</td>
                <td>{agent.providerAlias}</td>
                <td>{agent.protocol}</td>
                <td>
                  {agent.isCustom && (
                    <button
                      className={buttonClass}
                      disabled={busy}
                      onClick={() => void run(() => removeAcpAgent(agent.id), "Agent removed.")}
                    >
                      Remove
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium text-text-main">Add a custom agent</h2>
        <div className="grid gap-3 md:grid-cols-3">
          {field("id", "Id", "my-agent")}
          {field("name", "Name", "My agent")}
          {field("binary", "Binary", "my-agent")}
          {field("versionCommand", "Version command", "my-agent --version")}
          {field("providerAlias", "Provider alias (optional)")}
          {field("spawnArgs", "Spawn arguments (space separated)")}
          <label className="flex flex-col gap-1 text-sm">
            Protocol
            <select
              className={inputClass}
              value={draft.protocol}
              onChange={(event) =>
                setDraft({ ...draft, protocol: event.target.value as "stdio" | "http" })
              }
            >
              <option value="stdio">stdio</option>
              <option value="http">http</option>
            </select>
          </label>
        </div>
        <div>
          <button
            className={buttonClass}
            disabled={busy || !draft.id || !draft.name || !draft.binary || !draft.versionCommand}
            onClick={() => void add()}
          >
            Add agent
          </button>
        </div>
      </section>
    </div>
  );
}
