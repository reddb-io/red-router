import { useEffect, useState } from "react";
import {
  getPlugin,
  installPlugin,
  listMarketplace,
  listPlugins,
  savePluginConfig,
  scanPlugins,
  setPluginActive,
  uninstallPlugin,
  type MarketplacePlugin,
  type PluginDetail,
  type PluginSummary,
} from "./api/plugins";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const buttonClass =
  "rounded border border-border px-3 py-1.5 text-sm text-text-main hover:bg-surface disabled:opacity-50";

/** A config value typed for its schema field. */
function typed(type: string, raw: string): unknown {
  if (type === "number") return raw.trim() === "" ? raw : Number(raw);
  if (type === "boolean") return raw === "true";
  return raw;
}

export default function Plugins() {
  const [plugins, setPlugins] = useState<PluginSummary[]>([]);
  const [market, setMarket] = useState<MarketplacePlugin[] | null>(null);
  const [detail, setDetail] = useState<PluginDetail | null>(null);
  const [draft, setDraft] = useState<Record<string, string>>({});
  const [directory, setDirectory] = useState("");
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void listPlugins(controller.signal)
      .then(setPlugins)
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Cannot load plugins");
      });
    return () => controller.abort();
  }, [revision]);

  const run = async (action: () => Promise<string | void>, done: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const message = await action();
      setNotice(message || done);
      setRevision((value) => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed");
    } finally {
      setBusy(false);
    }
  };

  const open = (name: string) =>
    run(async () => {
      const plugin = await getPlugin(name);
      setDetail(plugin);
      setDraft(
        Object.fromEntries(
          Object.keys(plugin.configSchema).map((key) => [
            key,
            String(plugin.config[key] ?? plugin.configSchema[key].default ?? ""),
          ])
        )
      );
    }, "");

  const saveConfig = (plugin: PluginDetail) =>
    run(async () => {
      const config: Record<string, unknown> = { ...plugin.config };
      for (const [key, field] of Object.entries(plugin.configSchema)) {
        if (draft[key] !== undefined && draft[key] !== "") config[key] = typed(field.type, draft[key]);
      }
      await savePluginConfig(plugin.name, config);
      setDetail(await getPlugin(plugin.name));
    }, "Configuration saved.");

  return (
    <div className="flex flex-col gap-6">
      <header>
        <h1 className="text-xl font-semibold text-text-main">Plugins</h1>
        <p className="text-sm text-text-muted">
          Request hooks installed from a local directory. Each active plugin runs in its own Node.js
          process; without Node.js plugins are kept but cannot be activated.
        </p>
      </header>
      {error && <p className="text-sm text-red-500">{error}</p>}
      {notice && <p className="text-sm text-green-600">{notice}</p>}

      <section className="flex flex-col gap-3">
        <div className="flex items-center gap-3">
          <h2 className="font-medium text-text-main">Installed ({plugins.length})</h2>
          <button
            className={buttonClass}
            disabled={busy}
            onClick={() =>
              void run(async () => {
                const result = await scanPlugins();
                const skipped = result.errors.map((entry) => `${entry.name}: ${entry.error}`);
                return `Found ${result.discovered} plugin(s).${skipped.length ? ` Skipped ${skipped.join("; ")}` : ""}`;
              }, "")
            }
          >
            Scan plugin directory
          </button>
        </div>
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-text-muted">
              <th>Plugin</th>
              <th>Version</th>
              <th>Status</th>
              <th>Hooks</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {plugins.map((plugin) => (
              <tr key={plugin.id} className="align-top">
                <td>
                  <div className="text-text-main">{plugin.name}</div>
                  <div className="text-text-muted">{plugin.description ?? ""}</div>
                </td>
                <td>{plugin.version}</td>
                <td>{plugin.status}</td>
                <td className="break-all">{plugin.hooks.join(", ")}</td>
                <td className="flex gap-2">
                  <button
                    className={buttonClass}
                    disabled={busy}
                    onClick={() =>
                      void run(
                        () => setPluginActive(plugin.name, plugin.status !== "active"),
                        plugin.status === "active" ? "Plugin deactivated." : "Plugin activated."
                      )
                    }
                  >
                    {plugin.status === "active" ? "Deactivate" : "Activate"}
                  </button>
                  <button className={buttonClass} disabled={busy} onClick={() => void open(plugin.name)}>
                    Configure
                  </button>
                  <button
                    className={buttonClass}
                    disabled={busy}
                    onClick={() => {
                      if (window.confirm(`Uninstall ${plugin.name}? Its directory is deleted.`))
                        void run(() => uninstallPlugin(plugin.name), "Plugin uninstalled.");
                    }}
                  >
                    Uninstall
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
                {detail.name} {detail.version} · {detail.status}
              </h3>
              <button className={buttonClass} onClick={() => setDetail(null)}>
                Close
              </button>
            </div>
            <p className="break-all text-text-muted">{detail.pluginDir}</p>
            {detail.errorMessage && <p className="text-red-500">{detail.errorMessage}</p>}
            {Object.keys(detail.configSchema).length === 0 && (
              <p className="text-text-muted">This plugin declares no configuration.</p>
            )}
            {Object.entries(detail.configSchema).map(([key, field]) => (
              <label key={key} className="flex flex-col gap-1">
                <span className="text-text-main">
                  {key}
                  {field.description ? ` — ${field.description}` : ""}
                </span>
                {field.type === "select" || field.type === "boolean" ? (
                  <select
                    className={inputClass}
                    value={draft[key] ?? ""}
                    onChange={(event) => setDraft({ ...draft, [key]: event.target.value })}
                  >
                    <option value="" />
                    {(field.type === "boolean" ? ["true", "false"] : (field.enum ?? [])).map((option) => (
                      <option key={option} value={option}>
                        {option}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    className={inputClass}
                    type={field.type === "number" ? "number" : "text"}
                    min={field.min}
                    max={field.max}
                    value={draft[key] ?? ""}
                    onChange={(event) => setDraft({ ...draft, [key]: event.target.value })}
                  />
                )}
              </label>
            ))}
            {Object.keys(detail.configSchema).length > 0 && (
              <button className={buttonClass} disabled={busy} onClick={() => void saveConfig(detail)}>
                Save configuration
              </button>
            )}
          </div>
        )}
      </section>

      <section className="flex flex-col gap-2">
        <h2 className="font-medium text-text-main">Install from a directory</h2>
        <p className="text-sm text-text-muted">
          An absolute path on the server holding a plugin.json (or plugin subdirectories). The plugin
          is copied into the plugin directory; a newer version upgrades the installed one.
        </p>
        <div className="flex gap-2">
          <input
            className={inputClass}
            placeholder="/path/to/plugin"
            value={directory}
            onChange={(event) => setDirectory(event.target.value)}
          />
          <button
            className={buttonClass}
            disabled={busy || !directory.trim()}
            onClick={() =>
              void run(async () => {
                await installPlugin(directory.trim());
                setDirectory("");
              }, "Plugin installed.")
            }
          >
            Install
          </button>
        </div>
      </section>

      <section className="flex flex-col gap-2">
        <div className="flex items-center gap-3">
          <h2 className="font-medium text-text-main">Marketplace</h2>
          <button
            className={buttonClass}
            disabled={busy}
            onClick={() => void run(async () => setMarket(await listMarketplace()), "")}
          >
            Browse
          </button>
        </div>
        {market && (
          <ul className="text-sm">
            {market.map((entry) => (
              <li key={entry.name}>
                <span className="text-text-main">{entry.name}</span> {entry.version} —{" "}
                <span className="text-text-muted">{entry.description}</span>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
