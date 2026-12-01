import { useCallback, useEffect, useState } from "react";
import {
  createRustCliToken,
  listRustCliTokens,
  revokeRustCliToken,
  type RustCliToken,
  type RustCliTokenScope,
} from "./api/browserClient";

const scopeLabels: Record<RustCliTokenScope, string> = {
  read: "Read: inspect only",
  write: "Write: read and change configuration",
  admin: "Admin: everything, including keys, tokens, identity and settings",
};

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";

function when(value: string | null): string {
  if (!value) return "never";
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString();
}

function status(token: RustCliToken, now: number): string {
  if (token.revokedAt) return "revoked";
  if (token.expiresAt) {
    const expires = new Date(token.expiresAt).getTime();
    if (Number.isFinite(expires) && expires <= now) return "expired";
  }
  return "active";
}

export default function AccessTokens() {
  const [tokens, setTokens] = useState<RustCliToken[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [secret, setSecret] = useState("");
  const [name, setName] = useState("");
  const [scope, setScope] = useState<RustCliTokenScope>("read");
  const [expiresInDays, setExpiresInDays] = useState("");
  const [now] = useState(() => Date.now());

  const reload = useCallback(async () => setTokens(await listRustCliTokens()), []);

  useEffect(() => {
    let active = true;
    void listRustCliTokens()
      .then((rows) => {
        if (active) setTokens(rows);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load access tokens");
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
      if (!trimmed) throw new Error("Enter a name for the token.");
      const days = expiresInDays.trim();
      const parsedDays = days ? Number(days) : undefined;
      if (
        parsedDays !== undefined &&
        (!Number.isInteger(parsedDays) || parsedDays < 1 || parsedDays > 3650)
      ) {
        throw new Error("Expiry must be a whole number of days from 1 to 3650.");
      }
      setSecret("");
      const created = await createRustCliToken({
        name: trimmed,
        scope,
        ...(parsedDays !== undefined ? { expiresInDays: parsedDays } : {}),
      });
      setSecret(created.secret);
      setName("");
      setExpiresInDays("");
      setNotice("Access token created.");
      await reload();
    }, "Cannot create the access token");

  const revoke = (token: RustCliToken) => {
    if (!window.confirm(`Revoke the access token “${token.name}”? It stops working at once.`)) {
      return;
    }
    void run(async () => {
      await revokeRustCliToken(token.id);
      setNotice("Access token revoked.");
      await reload();
    }, "Cannot revoke the access token");
  };

  if (loading) return <main className="p-6">Loading access tokens…</main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <h1 className="text-2xl font-semibold">CLI access tokens</h1>
        <p className="mt-1 max-w-3xl text-sm text-text-muted">
          Scoped credentials for the command line and automation against the management API. Send
          one as <code>Authorization: Bearer oma_live_…</code>. A <em>read</em> token can only
          inspect, <em>write</em> can also change configuration, and <em>admin</em> also reaches
          client keys, tokens, identity, instance settings and legacy adoption. Only a hash of each
          token is stored.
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
          <p className="text-sm font-medium">Token: copy it now, it is not shown again.</p>
          <code className="block break-all rounded bg-muted/50 p-2 text-sm">{secret}</code>
        </div>
      )}

      <section className="space-y-4 rounded-xl border border-border bg-surface/50 p-4">
        <h2 className="font-semibold">Create a token</h2>
        <div className="grid gap-3 md:grid-cols-3">
          <label className="text-sm">
            Name
            <input
              className={inputClass}
              value={name}
              maxLength={100}
              placeholder="ci-runner"
              onChange={(event) => setName(event.target.value)}
            />
          </label>
          <label className="text-sm">
            Scope
            <select
              className={inputClass}
              value={scope}
              onChange={(event) => setScope(event.target.value as RustCliTokenScope)}
            >
              {(Object.keys(scopeLabels) as RustCliTokenScope[]).map((value) => (
                <option key={value} value={value}>
                  {scopeLabels[value]}
                </option>
              ))}
            </select>
          </label>
          <label className="text-sm">
            Expires after (days)
            <input
              className={inputClass}
              inputMode="numeric"
              value={expiresInDays}
              placeholder="Never"
              onChange={(event) => setExpiresInDays(event.target.value)}
            />
          </label>
        </div>
        <button
          type="button"
          className="rounded bg-primary px-4 py-2 text-sm font-medium text-white disabled:opacity-50"
          disabled={busy}
          onClick={() => void create()}
        >
          Create token
        </button>
      </section>

      <section className="space-y-3">
        <h2 className="font-semibold">Tokens</h2>
        {tokens.length === 0 ? (
          <p className="text-sm text-text-muted">No access tokens yet.</p>
        ) : (
          <div className="overflow-x-auto rounded-xl border border-border">
            <table className="w-full text-left text-sm">
              <thead className="bg-muted/40 text-xs uppercase text-text-muted">
                <tr>
                  <th className="px-3 py-2">Name</th>
                  <th className="px-3 py-2">Token</th>
                  <th className="px-3 py-2">Scope</th>
                  <th className="px-3 py-2">Status</th>
                  <th className="px-3 py-2">Created</th>
                  <th className="px-3 py-2">Last used</th>
                  <th className="px-3 py-2">Expires</th>
                  <th className="px-3 py-2" />
                </tr>
              </thead>
              <tbody>
                {tokens.map((token) => {
                  const state = status(token, now);
                  return (
                    <tr key={token.id} className="border-t border-border">
                      <td className="px-3 py-2">{token.name}</td>
                      <td className="px-3 py-2">
                        <code>{token.tokenPrefix}…</code>
                      </td>
                      <td className="px-3 py-2">{token.scope}</td>
                      <td className="px-3 py-2">{state}</td>
                      <td className="px-3 py-2">{when(token.createdAt)}</td>
                      <td className="px-3 py-2">{when(token.lastUsedAt)}</td>
                      <td className="px-3 py-2">
                        {token.expiresAt ? when(token.expiresAt) : "never"}
                      </td>
                      <td className="px-3 py-2 text-right">
                        {state === "active" && (
                          <button
                            type="button"
                            className="text-error disabled:opacity-50"
                            disabled={busy}
                            onClick={() => revoke(token)}
                          >
                            Revoke
                          </button>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </main>
  );
}
