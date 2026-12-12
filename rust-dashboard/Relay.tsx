import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useState } from "react";
import {
  createRustRelayToken,
  deleteRustRelayToken,
  listRustClientKeys,
  listRustRelayTokens,
  setRustRelayTokenEnabled,
  type RustClientKey,
  type RustRelayToken,
} from "./api/browserClient";
import {
  Button,
  DataTable,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  Surface,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";

function when(seconds: number | null): string {
  if (!seconds) return "never";
  return new Date(seconds * 1000).toLocaleString();
}

function patterns(raw: string): string {
  try {
    const list: unknown = JSON.parse(raw);
    return Array.isArray(list) && list.length > 0 ? list.join(", ") : "*";
  } catch {
    return raw;
  }
}

function positive(value: string, label: string): number | undefined {
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  const parsed = Number(trimmed);
  if (!Number.isInteger(parsed) || parsed < 1) throw new Error(`${label} must be a whole number.`);
  return parsed;
}

/** Legacy RelayProxyClient: relay tokens for external chat consumers. */
export default function Relay() {
  const { askConfirmation } = useDashboardDialogs();
  const [tokens, setTokens] = useState<RustRelayToken[]>([]);
  const [keys, setKeys] = useState<RustClientKey[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [secret, setSecret] = useState("");
  const [name, setName] = useState("");
  const [clientKeyId, setClientKeyId] = useState("");
  const [models, setModels] = useState("");
  const [perMinute, setPerMinute] = useState("");
  const [perDay, setPerDay] = useState("");

  const reload = useCallback(async () => setTokens(await listRustRelayTokens()), []);

  useEffect(() => {
    let active = true;
    void Promise.all([listRustRelayTokens(), listRustClientKeys()])
      .then(([rows, clientKeys]) => {
        if (!active) return;
        setTokens(rows);
        setKeys(clientKeys);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load relay tokens");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const run = async (action: () => Promise<void>, failure: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : failure);
    } finally {
      setBusy(false);
    }
  };

  const create = () =>
    run(async () => {
      const trimmed = name.trim();
      if (!trimmed) throw new Error("Enter a name for the relay token.");
      if (!clientKeyId) throw new Error("Choose the client key the relay token runs as.");
      const allowedModels = models
        .split(",")
        .map((model) => model.trim())
        .filter(Boolean);
      const maxRequestsPerMinute = positive(perMinute, "Requests per minute");
      const maxRequestsPerDay = positive(perDay, "Requests per day");
      setSecret("");
      const created = await createRustRelayToken({
        name: trimmed,
        clientKeyId,
        ...(allowedModels.length > 0 ? { allowedModels } : {}),
        ...(maxRequestsPerMinute ? { maxRequestsPerMinute } : {}),
        ...(maxRequestsPerDay ? { maxRequestsPerDay } : {}),
      });
      setSecret(created.secret);
      setName("");
      setModels("");
      setPerMinute("");
      setPerDay("");
      setNotice("Relay token created.");
      await reload();
    }, "Cannot create the relay token");

  const toggle = (token: RustRelayToken) =>
    void run(async () => {
      await setRustRelayTokenEnabled(token.id, !token.enabled);
      await reload();
    }, "Cannot change the relay token");

  const remove = async (token: RustRelayToken) => {
    if (!await askConfirmation(`Delete the relay token “${token.name}”? It stops working at once.`)) {
      return;
    }
    void run(async () => {
      await deleteRustRelayToken(token.id);
      setNotice("Relay token deleted.");
      await reload();
    }, "Cannot delete the relay token");
  };

  const keyLabel = (id: string) => keys.find((key) => key.id === id)?.label ?? id;

  if (loading) return <main className="p-6"><LoadingStatus>Loading relay tokens…</LoadingStatus></main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <PageTitle>Relay</PageTitle>
        <p className="mt-1 max-w-3xl text-sm text-ink-muted">
          Relay tokens let an external consumer call <code>/v1/relay/chat/completions</code> with{" "}
          <code>Authorization: Bearer relay_…</code> or <code>X-Relay-Token</code>. Each token runs
          as a client key, whose policy still applies; the token can only narrow it with allowed
          model patterns and request limits. Only a hash of each token is stored.
        </p>
      </header>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {notice && (
        <Feedback as="p" tone="success" role="status">
          {notice}
        </Feedback>
      )}
      {secret && (
        <Feedback tone="warning" role="status" className="space-y-2">
          <p className="text-sm font-medium">Relay token: copy it now, it is not shown again.</p>
          <code className="block break-all rounded bg-muted/50 p-2 text-sm">{secret}</code>
        </Feedback>
      )}

      <Surface as="section" className="space-y-4 p-4">
        <SectionTitle>Create a relay token</SectionTitle>
        <div className="grid gap-3 md:grid-cols-3">
          <FieldLabel className="text-sm">
            Name
            <TextInput
              value={name}
              maxLength={100}
              placeholder="edge-worker"
              onChange={(event) => setName(event.target.value)}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Runs as client key
            <SelectField
              value={clientKeyId}
              onChange={(event) => setClientKeyId(event.target.value)}
            >
              <option value="">Choose a key</option>
              {keys.map((key) => (
                <option key={key.id} value={key.id}>
                  {key.label || key.id}
                </option>
              ))}
            </SelectField>
          </FieldLabel>
          <FieldLabel className="text-sm">
            Allowed models
            <TextInput
              value={models}
              placeholder="* (all), or claude-*, gpt-4o"
              onChange={(event) => setModels(event.target.value)}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Requests per minute
            <TextInput
              inputMode="numeric"
              value={perMinute}
              placeholder="60"
              onChange={(event) => setPerMinute(event.target.value)}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Requests per day
            <TextInput
              inputMode="numeric"
              value={perDay}
              placeholder="10000"
              onChange={(event) => setPerDay(event.target.value)}
            />
          </FieldLabel>
        </div>
        <Button
          type="button"
          disabled={busy}
          onClick={() => void create()}
        >
          Create relay token
        </Button>
      </Surface>

      <section className="space-y-3">
        <SectionTitle>Relay tokens</SectionTitle>
        {tokens.length === 0 ? (
          <p className="text-sm text-ink-muted">No relay tokens yet.</p>
        ) : (
          <div className="overflow-x-auto rounded-xl border border-elevation-base-border">
            <DataTable className="w-full text-left text-sm">
              <TableHeader className="bg-muted/40 text-xs uppercase text-ink-muted">
                <TableRow>
                  <TableHeading className="px-3 py-2">Name</TableHeading>
                  <TableHeading className="px-3 py-2">Token</TableHeading>
                  <TableHeading className="px-3 py-2">Client key</TableHeading>
                  <TableHeading className="px-3 py-2">Models</TableHeading>
                  <TableHeading className="px-3 py-2">Limits</TableHeading>
                  <TableHeading className="px-3 py-2">Status</TableHeading>
                  <TableHeading className="px-3 py-2">Last used</TableHeading>
                  <TableHeading className="px-3 py-2" />
                </TableRow>
              </TableHeader>
              <tbody>
                {tokens.map((token) => (
                  <TableRow key={token.id} className="border-t border-elevation-base-border">
                    <TableCell className="px-3 py-2">{token.name}</TableCell>
                    <TableCell className="px-3 py-2">
                      <code>{token.tokenPrefix}…</code>
                    </TableCell>
                    <TableCell className="px-3 py-2">{keyLabel(token.clientKeyId)}</TableCell>
                    <TableCell className="px-3 py-2">{patterns(token.allowedModels)}</TableCell>
                    <TableCell className="px-3 py-2">
                      {token.maxRequestsPerMinute}/min, {token.maxRequestsPerDay}/day
                    </TableCell>
                    <TableCell className="px-3 py-2">{token.enabled ? "enabled" : "disabled"}</TableCell>
                    <TableCell className="px-3 py-2">{when(token.lastUsedAt)}</TableCell>
                    <TableCell className="space-x-3 px-3 py-2 text-right">
                      <Button variant="secondary"
                        type="button"
                        disabled={busy}
                        onClick={() => toggle(token)}
                      >
                        {token.enabled ? "Disable" : "Enable"}
                      </Button>
                      <Button variant="danger"
                        type="button"
                        disabled={busy}
                        onClick={() => remove(token)}
                      >
                        Delete
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
              </tbody>
            </DataTable>
          </div>
        )}
      </section>
    </main>
  );
}
