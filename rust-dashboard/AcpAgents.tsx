import { useEffect, useState } from "react";
import {
  addAcpAgent,
  listAcpAgents,
  refreshAcpAgents,
  removeAcpAgent,
  type AcpAgentListing,
} from "./api/acpAgents";
import {
  Button,
  DataTable,
  FieldLabel,
  PageTitle,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";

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
        <PageTitle className="text-foreground">ACP agents</PageTitle>
        <p className="text-sm text-ink-muted">
          CLI agents found on the gateway host. Each agent&apos;s version command runs directly (no
          shell) with a five-second limit; results are cached for a minute. A custom agent&apos;s
          command must run its own binary with at most one version flag.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}
      {notice && <p className="text-sm text-feedback-success-foreground">{notice}</p>}

      <section className="flex flex-col gap-3">
        <div className="flex items-center gap-3">
          <SectionTitle className="text-foreground">
            Agents
            {listing &&
              ` (${listing.summary.installed} of ${listing.summary.total} installed, ${listing.summary.custom} custom)`}
          </SectionTitle>
          <Button variant="secondary" type="submit"
            disabled={busy}
            onClick={() => void run(refreshAcpAgents, "Agents detected again.")}
          >
            Detect again
          </Button>
        </div>
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Agent</TableHeading>
              <TableHeading>Binary</TableHeading>
              <TableHeading>Version</TableHeading>
              <TableHeading>Provider</TableHeading>
              <TableHeading>Protocol</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {(listing?.agents ?? []).map((agent) => (
              <TableRow key={`${agent.isCustom ? "custom" : "built-in"}-${agent.id}`} className="align-top">
                <TableCell>
                  {agent.name} <code className="text-ink-muted">{agent.id}</code>
                  {agent.isCustom && <span className="ml-2 text-xs text-ink-muted">custom</span>}
                </TableCell>
                <TableCell className="break-all">
                  <code>{agent.versionCommand}</code>
                </TableCell>
                <TableCell>{agent.installed ? agent.version || "installed" : "not found"}</TableCell>
                <TableCell>{agent.providerAlias}</TableCell>
                <TableCell>{agent.protocol}</TableCell>
                <TableCell>
                  {agent.isCustom && (
                    <Button variant="secondary" type="submit"
                      disabled={busy}
                      onClick={() => void run(() => removeAcpAgent(agent.id), "Agent removed.")}
                    >
                      Remove
                    </Button>
                  )}
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
      </section>

      <section className="flex flex-col gap-3">
        <SectionTitle className="text-foreground">Add a custom agent</SectionTitle>
        <div className="grid gap-3 md:grid-cols-3">
          {field("id", "Id", "my-agent")}
          {field("name", "Name", "My agent")}
          {field("binary", "Binary", "my-agent")}
          {field("versionCommand", "Version command", "my-agent --version")}
          {field("providerAlias", "Provider alias (optional)")}
          {field("spawnArgs", "Spawn arguments (space separated)")}
          <FieldLabel className="flex flex-col gap-1 text-sm">
            Protocol
            <SelectField
              value={draft.protocol}
              onChange={(event) =>
                setDraft({ ...draft, protocol: event.target.value as "stdio" | "http" })
              }
            >
              <option value="stdio">stdio</option>
              <option value="http">http</option>
            </SelectField>
          </FieldLabel>
        </div>
        <div>
          <Button variant="secondary" type="submit"
            disabled={busy || !draft.id || !draft.name || !draft.binary || !draft.versionCommand}
            onClick={() => void add()}
          >
            Add agent
          </Button>
        </div>
      </section>
    </div>
  );
}
