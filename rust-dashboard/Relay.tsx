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

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";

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

  const remove = (token: RustRelayToken) => {
    if (!window.confirm(`Delete the relay token “${token.name}”? It stops working at once.`)) {
      return;
    }
    void run(async () => {
      await deleteRustRelayToken(token.id);
      setNotice("Relay token deleted.");
      await reload();
    }, "Cannot delete the relay token");
  };

  const keyLabel = (id: string) => keys.find((key) => key.id === id)?.label ?? id;

  if (loading) return <main className="p-6">Loading relay tokens…</main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <h1 className="text-2xl font-semibold">Relay</h1>
        <p className="mt-1 max-w-3xl text-sm text-text-muted">
          Relay tokens let an external consumer call <code>/v1/relay/chat/completions</code> with{" "}
          <code>Authorization: Bearer relay_…</code> or <code>X-Relay-Token</code>. Each token runs
          as a client key, whose policy still applies; the token can only narrow it with allowed
          model patterns and request limits. Only a hash of each token is stored.
        </p>
      </header>
      {error && (
        <p role="alert" className="rounded border border-error/30 p-3 text-error">
          {error}
        </p>
      )}
      {notice && (
        <p role="status" className="rounded border border-success/30 p-3 text-success">
          {notice}
        </p>
      )}
      {secret && (
        <div role="status" className="space-y-2 rounded border border-warning/30 p-3">
          <p className="text-sm font-medium">Relay token: copy it now, it is not shown again.</p>
          <code className="block break-all rounded bg-muted/50 p-2 text-sm">{secret}</code>
        </div>
      )}

      <section className="space-y-4 rounded-xl border border-border bg-surface/50 p-4">
        <h2 className="font-semibold">Create a relay token</h2>
        <div className="grid gap-3 md:grid-cols-3">
          <label className="text-sm">
            Name
            <input
              className={inputClass}
              value={name}
              maxLength={100}
              placeholder="edge-worker"
              onChange={(event) => setName(event.target.value)}
            />
          </label>
          <label className="text-sm">
            Runs as client key
            <select
              className={inputClass}
              value={clientKeyId}
              onChange={(event) => setClientKeyId(event.target.value)}
            >
              <option value="">Choose a key</option>
              {keys.map((key) => (
                <option key={key.id} value={key.id}>
                  {key.label || key.id}
                </option>
              ))}
            </select>
          </label>
          <label className="text-sm">
            Allowed models
            <input
              className={inputClass}
              value={models}
              placeholder="* (all), or claude-*, gpt-4o"
              onChange={(event) => setModels(event.target.value)}
            />
          </label>
          <label className="text-sm">
            Requests per minute
            <input
              className={inputClass}
              inputMode="numeric"
              value={perMinute}
              placeholder="60"
              onChange={(event) => setPerMinute(event.target.value)}
            />
          </label>
          <label className="text-sm">
            Requests per day
            <input
              className={inputClass}
              inputMode="numeric"
              value={perDay}
              placeholder="10000"
              onChange={(event) => setPerDay(event.target.value)}
            />
          </label>
        </div>
        <button
          type="button"
          className="rounded bg-primary px-4 py-2 text-sm font-medium text-white disabled:opacity-50"
          disabled={busy}
          onClick={() => void create()}
        >
          Create relay token
        </button>
      </section>

      <section className="space-y-3">
        <h2 className="font-semibold">Relay tokens</h2>
        {tokens.length === 0 ? (
          <p className="text-sm text-text-muted">No relay tokens yet.</p>
        ) : (
          <div className="overflow-x-auto rounded-xl border border-border">
            <table className="w-full text-left text-sm">
              <thead className="bg-muted/40 text-xs uppercase text-text-muted">
                <tr>
                  <th className="px-3 py-2">Name</th>
                  <th className="px-3 py-2">Token</th>
                  <th className="px-3 py-2">Client key</th>
                  <th className="px-3 py-2">Models</th>
                  <th className="px-3 py-2">Limits</th>
                  <th className="px-3 py-2">Status</th>
                  <th className="px-3 py-2">Last used</th>
                  <th className="px-3 py-2" />
                </tr>
              </thead>
              <tbody>
                {tokens.map((token) => (
                  <tr key={token.id} className="border-t border-border">
                    <td className="px-3 py-2">{token.name}</td>
                    <td className="px-3 py-2">
                      <code>{token.tokenPrefix}…</code>
                    </td>
                    <td className="px-3 py-2">{keyLabel(token.clientKeyId)}</td>
                    <td className="px-3 py-2">{patterns(token.allowedModels)}</td>
                    <td className="px-3 py-2">
                      {token.maxRequestsPerMinute}/min, {token.maxRequestsPerDay}/day
                    </td>
                    <td className="px-3 py-2">{token.enabled ? "enabled" : "disabled"}</td>
                    <td className="px-3 py-2">{when(token.lastUsedAt)}</td>
                    <td className="space-x-3 px-3 py-2 text-right">
                      <button
                        type="button"
                        className="disabled:opacity-50"
                        disabled={busy}
                        onClick={() => toggle(token)}
                      >
                        {token.enabled ? "Disable" : "Enable"}
                      </button>
                      <button
                        type="button"
                        className="text-error disabled:opacity-50"
                        disabled={busy}
                        onClick={() => remove(token)}
                      >
                        Delete
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </main>
  );
}
