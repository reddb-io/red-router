import { useCallback, useEffect, useState } from "react";
import {
  addRustProxyPoolMember,
  createRustProxy,
  deleteRustProxy,
  getRustProxyHealth,
  getRustProxySettings,
  listRustProxies,
  listRustProxyAssignments,
  removeRustProxyPoolMember,
  saveRustProxySettings,
  setRustProxyPoolStrategy,
  updateRustProxy,
  type RustProxy,
  type RustProxyAssignment,
  type RustProxyHealth,
  type RustProxyScope,
  type RustProxySettings,
  type RustProxyStrategy,
} from "./api/browserClient";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";

type Draft = {
  name: string;
  type: string;
  host: string;
  port: string;
  username: string;
  password: string;
  family: string;
};

const emptyDraft: Draft = {
  name: "",
  type: "http",
  host: "",
  port: "",
  username: "",
  password: "",
  family: "auto",
};

const scopeLabels: Record<RustProxyScope, string> = {
  global: "Global (every account)",
  provider: "Provider",
  account: "Account",
  combo: "Combo (stored, not applied yet)",
};

interface Snapshot {
  proxies: RustProxy[];
  assignments: RustProxyAssignment[];
  settings: RustProxySettings;
  health: RustProxyHealth[];
}

async function loadSnapshot(): Promise<Snapshot> {
  const [proxies, assignments, settings, health] = await Promise.all([
    listRustProxies(),
    listRustProxyAssignments(),
    getRustProxySettings(),
    getRustProxyHealth(),
  ]);
  return { proxies, assignments, settings, health };
}

// The last 24 hours of attempts through a proxy, from the daemon's memory.
function healthLabel(health: RustProxyHealth | undefined): string {
  if (!health || health.totalRequests === 0) return "no traffic";
  const rate = health.successRate === null ? "-" : `${health.successRate}%`;
  const latency = health.avgLatencyMs === null ? "" : `, ${health.avgLatencyMs} ms`;
  return `${rate} of ${health.totalRequests}${latency}`;
}

// A member the refusal memory set aside moves to the back of its pools.
function setAsideLabel(health: RustProxyHealth | undefined): string {
  if (!health?.setAside) return "-";
  const until = new Date(health.setAside.endsAt).toLocaleTimeString();
  return `${health.setAside.kind.split("_").join(" ")} until ${until}`;
}

export default function Proxies() {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [draft, setDraft] = useState<Draft>(emptyDraft);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [scope, setScope] = useState<RustProxyScope>("global");
  const [scopeId, setScopeId] = useState("");
  const [memberId, setMemberId] = useState("");
  const [strategy, setStrategy] = useState<RustProxyStrategy>("round-robin");
  const [stickyMinutes, setStickyMinutes] = useState("30");
  const [directAccounts, setDirectAccounts] = useState("");

  const reload = useCallback(async () => {
    const next = await loadSnapshot();
    setSnapshot(next);
    setDirectAccounts(next.settings.directAccounts.join("\n"));
  }, []);

  useEffect(() => {
    let active = true;
    void loadSnapshot()
      .then((next) => {
        if (!active) return;
        setSnapshot(next);
        setDirectAccounts(next.settings.directAccounts.join("\n"));
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load proxies");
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
      const port = Number(draft.port);
      if (!draft.name.trim() || !draft.host.trim() || !Number.isInteger(port)) {
        throw new Error("Enter a name, a host and a port.");
      }
      await createRustProxy({
        name: draft.name.trim(),
        type: draft.type,
        host: draft.host.trim(),
        port,
        family: draft.family,
        ...(draft.username ? { username: draft.username } : {}),
        ...(draft.password ? { password: draft.password } : {}),
      });
      setDraft(emptyDraft);
      setNotice("Proxy added.");
      await reload();
    }, "Cannot add the proxy");

  const toggle = (proxy: RustProxy) =>
    run(async () => {
      await updateRustProxy(proxy.id, {
        status: proxy.status === "active" ? "inactive" : "active",
      });
      await reload();
    }, "Cannot update the proxy");

  const remove = (proxy: RustProxy) => {
    if (!window.confirm(`Delete the proxy “${proxy.name}” and its pool memberships?`)) return;
    void run(async () => {
      await deleteRustProxy(proxy.id, true);
      setNotice("Proxy deleted.");
      await reload();
    }, "Cannot delete the proxy");
  };

  const addMember = () =>
    run(async () => {
      if (!memberId) throw new Error("Choose a proxy.");
      if (scope !== "global" && !scopeId.trim()) throw new Error("Enter the scope id.");
      await addRustProxyPoolMember(scope, scopeId.trim(), memberId);
      setNotice("Pool member added.");
      await reload();
    }, "Cannot add the pool member");

  const removeMember = (assignment: RustProxyAssignment) =>
    run(async () => {
      await removeRustProxyPoolMember(assignment.scope, assignment.scopeId, assignment.proxyId);
      await reload();
    }, "Cannot remove the pool member");

  const saveStrategy = () =>
    run(async () => {
      if (scope !== "global" && !scopeId.trim()) throw new Error("Enter the scope id.");
      const minutes = Number(stickyMinutes);
      await setRustProxyPoolStrategy(
        scope,
        scopeId.trim(),
        strategy,
        strategy === "sticky" && Number.isInteger(minutes) ? minutes : undefined
      );
      setNotice("Rotation saved.");
    }, "Cannot save the rotation");

  const saveSettings = (enabled: boolean) =>
    run(async () => {
      const accounts = directAccounts
        .split(/[\s,]+/)
        .map((value) => value.trim())
        .filter(Boolean);
      await saveRustProxySettings({ enabled, directAccounts: accounts });
      setNotice("Proxy settings saved.");
      await reload();
    }, "Cannot save the proxy settings");

  if (!snapshot) {
    return (
      <main className="p-6">
        {error ? (
          <p role="alert" className="text-error">
            {error}
          </p>
        ) : (
          "Loading proxies…"
        )}
      </main>
    );
  }
  const names = new Map(snapshot.proxies.map((proxy) => [proxy.id, proxy.name]));
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <h1 className="text-2xl font-semibold">Outbound proxies</h1>
        <p className="mt-1 max-w-3xl text-sm text-text-muted">
          Send upstream provider traffic through HTTP, HTTPS or SOCKS5 proxies. An account uses its
          own pool first, then its provider&apos;s pool, then the global pool; a pool rotates
          round-robin, at random or sticky. When every proxy of an assigned pool is dead the account
          is skipped instead of leaving directly. Credentials are stored encrypted.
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

      <section className="space-y-3 rounded-xl border border-border bg-surface/50 p-4">
        <h2 className="font-semibold">Instance</h2>
        <p className="text-sm">
          Proxying is <strong>{snapshot.settings.enabled ? "on" : "off"}</strong>.
        </p>
        <label className="block text-sm">
          Accounts that always go direct (one id per line)
          <textarea
            className={inputClass}
            rows={3}
            value={directAccounts}
            onChange={(event) => setDirectAccounts(event.target.value)}
          />
        </label>
        <div className="flex gap-2">
          <button
            type="button"
            className="rounded bg-primary px-4 py-2 text-sm font-medium text-white disabled:opacity-50"
            disabled={busy}
            onClick={() => void saveSettings(snapshot.settings.enabled)}
          >
            Save
          </button>
          <button
            type="button"
            className="rounded border border-border px-4 py-2 text-sm disabled:opacity-50"
            disabled={busy}
            onClick={() => void saveSettings(!snapshot.settings.enabled)}
          >
            {snapshot.settings.enabled ? "Turn proxying off" : "Turn proxying on"}
          </button>
        </div>
      </section>

      <section className="space-y-4 rounded-xl border border-border bg-surface/50 p-4">
        <h2 className="font-semibold">Add a proxy</h2>
        <div className="grid gap-3 md:grid-cols-4">
          <label className="text-sm">
            Name
            <input
              className={inputClass}
              value={draft.name}
              onChange={(event) => setDraft({ ...draft, name: event.target.value })}
            />
          </label>
          <label className="text-sm">
            Type
            <select
              className={inputClass}
              value={draft.type}
              onChange={(event) => setDraft({ ...draft, type: event.target.value })}
            >
              <option value="http">HTTP</option>
              <option value="https">HTTPS</option>
              <option value="socks5">SOCKS5</option>
            </select>
          </label>
          <label className="text-sm">
            Host
            <input
              className={inputClass}
              value={draft.host}
              onChange={(event) => setDraft({ ...draft, host: event.target.value })}
            />
          </label>
          <label className="text-sm">
            Port
            <input
              className={inputClass}
              inputMode="numeric"
              value={draft.port}
              onChange={(event) => setDraft({ ...draft, port: event.target.value })}
            />
          </label>
          <label className="text-sm">
            Username
            <input
              className={inputClass}
              autoComplete="off"
              value={draft.username}
              onChange={(event) => setDraft({ ...draft, username: event.target.value })}
            />
          </label>
          <label className="text-sm">
            Password
            <input
              className={inputClass}
              type="password"
              autoComplete="off"
              value={draft.password}
              onChange={(event) => setDraft({ ...draft, password: event.target.value })}
            />
          </label>
          <label className="text-sm">
            Address family
            <select
              className={inputClass}
              value={draft.family}
              onChange={(event) => setDraft({ ...draft, family: event.target.value })}
            >
              <option value="auto">Automatic</option>
              <option value="ipv4">IPv4 only</option>
              <option value="ipv6">IPv6 only</option>
            </select>
          </label>
        </div>
        <button
          type="button"
          className="rounded bg-primary px-4 py-2 text-sm font-medium text-white disabled:opacity-50"
          disabled={busy}
          onClick={() => void create()}
        >
          Add proxy
        </button>
      </section>

      <section className="space-y-3">
        <h2 className="font-semibold">Proxies</h2>
        {snapshot.proxies.length === 0 ? (
          <p className="text-sm text-text-muted">No proxies yet.</p>
        ) : (
          <div className="overflow-x-auto rounded-xl border border-border">
            <table className="w-full text-left text-sm">
              <thead className="bg-muted/40 text-xs uppercase text-text-muted">
                <tr>
                  <th className="px-3 py-2">Name</th>
                  <th className="px-3 py-2">Address</th>
                  <th className="px-3 py-2">Auth</th>
                  <th className="px-3 py-2">Status</th>
                  <th className="px-3 py-2">Pools</th>
                  <th className="px-3 py-2">Health (24 h)</th>
                  <th className="px-3 py-2">Set aside</th>
                  <th className="px-3 py-2" />
                </tr>
              </thead>
              <tbody>
                {snapshot.proxies.map((proxy) => (
                  <tr key={proxy.id} className="border-t border-border">
                    <td className="px-3 py-2">{proxy.name}</td>
                    <td className="px-3 py-2">
                      <code>
                        {proxy.type}://{proxy.host}:{proxy.port}
                      </code>
                      {proxy.family !== "auto" && ` (${proxy.family})`}
                    </td>
                    <td className="px-3 py-2">{proxy.username ? "yes" : "none"}</td>
                    <td className="px-3 py-2">{proxy.status}</td>
                    <td className="px-3 py-2">
                      {snapshot.assignments.filter((entry) => entry.proxyId === proxy.id).length}
                    </td>
                    <td className="px-3 py-2">
                      {healthLabel(snapshot.health.find((entry) => entry.proxyId === proxy.id))}
                    </td>
                    <td className="px-3 py-2">
                      {setAsideLabel(snapshot.health.find((entry) => entry.proxyId === proxy.id))}
                    </td>
                    <td className="space-x-3 px-3 py-2 text-right">
                      <button
                        type="button"
                        className="disabled:opacity-50"
                        disabled={busy}
                        onClick={() => void toggle(proxy)}
                      >
                        {proxy.status === "active" ? "Deactivate" : "Activate"}
                      </button>
                      <button
                        type="button"
                        className="text-error disabled:opacity-50"
                        disabled={busy}
                        onClick={() => remove(proxy)}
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

      <section className="space-y-4 rounded-xl border border-border bg-surface/50 p-4">
        <h2 className="font-semibold">Pools</h2>
        <div className="grid gap-3 md:grid-cols-4">
          <label className="text-sm">
            Scope
            <select
              className={inputClass}
              value={scope}
              onChange={(event) => setScope(event.target.value as RustProxyScope)}
            >
              {(Object.keys(scopeLabels) as RustProxyScope[]).map((value) => (
                <option key={value} value={value}>
                  {scopeLabels[value]}
                </option>
              ))}
            </select>
          </label>
          {scope !== "global" && (
            <label className="text-sm">
              {scope === "account" ? "Account id" : scope === "provider" ? "Provider" : "Combo id"}
              <input
                className={inputClass}
                value={scopeId}
                onChange={(event) => setScopeId(event.target.value)}
              />
            </label>
          )}
          <label className="text-sm">
            Proxy
            <select
              className={inputClass}
              value={memberId}
              onChange={(event) => setMemberId(event.target.value)}
            >
              <option value="">Choose…</option>
              {snapshot.proxies.map((proxy) => (
                <option key={proxy.id} value={proxy.id}>
                  {proxy.name}
                </option>
              ))}
            </select>
          </label>
          <div className="flex items-end">
            <button
              type="button"
              className="rounded bg-primary px-4 py-2 text-sm font-medium text-white disabled:opacity-50"
              disabled={busy}
              onClick={() => void addMember()}
            >
              Add to pool
            </button>
          </div>
          <label className="text-sm">
            Rotation
            <select
              className={inputClass}
              value={strategy}
              onChange={(event) => setStrategy(event.target.value as RustProxyStrategy)}
            >
              <option value="round-robin">Round-robin</option>
              <option value="random">Random</option>
              <option value="sticky">Sticky</option>
              <option value="latency">Lowest latency (first member until measured)</option>
            </select>
          </label>
          {strategy === "sticky" && (
            <label className="text-sm">
              Sticky window (minutes)
              <input
                className={inputClass}
                inputMode="numeric"
                value={stickyMinutes}
                onChange={(event) => setStickyMinutes(event.target.value)}
              />
            </label>
          )}
          <div className="flex items-end">
            <button
              type="button"
              className="rounded border border-border px-4 py-2 text-sm disabled:opacity-50"
              disabled={busy}
              onClick={() => void saveStrategy()}
            >
              Save rotation
            </button>
          </div>
        </div>
        {snapshot.assignments.length === 0 ? (
          <p className="text-sm text-text-muted">No pools yet.</p>
        ) : (
          <ul className="space-y-1 text-sm">
            {snapshot.assignments.map((assignment) => (
              <li key={assignment.id} className="flex items-center justify-between gap-3">
                <span>
                  <strong>{assignment.scope}</strong>
                  {assignment.scopeId ? ` ${assignment.scopeId}` : ""} #{assignment.position + 1}:{" "}
                  {names.get(assignment.proxyId) ?? assignment.proxyId}
                </span>
                <button
                  type="button"
                  className="text-error disabled:opacity-50"
                  disabled={busy}
                  onClick={() => void removeMember(assignment)}
                >
                  Remove
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
    </main>
  );
}
