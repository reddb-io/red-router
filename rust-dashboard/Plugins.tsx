import { useDashboardDialogs } from "./DashboardDialogs";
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
  TextInput,
} from "./components";

/** A config value typed for its schema field. */
function typed(type: string, raw: string): unknown {
  if (type === "number") return raw.trim() === "" ? raw : Number(raw);
  if (type === "boolean") return raw === "true";
  return raw;
}

export default function Plugins() {
  const { askConfirmation } = useDashboardDialogs();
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
        <PageTitle className="text-foreground">Plugins</PageTitle>
        <p className="text-sm text-ink-muted">
          Request hooks installed from a local directory. Each active plugin runs in its own Node.js
          process; without Node.js plugins are kept but cannot be activated.
        </p>
      </header>
      {error && <p className="text-sm text-feedback-danger-foreground">{error}</p>}
      {notice && <p className="text-sm text-feedback-success-foreground">{notice}</p>}

      <section className="flex flex-col gap-3">
        <div className="flex items-center gap-3">
          <SectionTitle className="text-foreground">Installed ({plugins.length})</SectionTitle>
          <Button variant="secondary" type="submit"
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
          </Button>
        </div>
        <DataTable className="w-full text-sm">
          <TableHeader>
            <TableRow className="text-left text-ink-muted">
              <TableHeading>Plugin</TableHeading>
              <TableHeading>Version</TableHeading>
              <TableHeading>Status</TableHeading>
              <TableHeading>Hooks</TableHeading>
              <TableHeading />
            </TableRow>
          </TableHeader>
          <tbody>
            {plugins.map((plugin) => (
              <TableRow key={plugin.id} className="align-top">
                <TableCell>
                  <div className="text-foreground">{plugin.name}</div>
                  <div className="text-ink-muted">{plugin.description ?? ""}</div>
                </TableCell>
                <TableCell>{plugin.version}</TableCell>
                <TableCell>{plugin.status}</TableCell>
                <TableCell className="break-all">{plugin.hooks.join(", ")}</TableCell>
                <TableCell className="flex gap-2">
                  <Button variant="secondary" type="submit"
                    disabled={busy}
                    onClick={() =>
                      void run(
                        () => setPluginActive(plugin.name, plugin.status !== "active"),
                        plugin.status === "active" ? "Plugin deactivated." : "Plugin activated."
                      )
                    }
                  >
                    {plugin.status === "active" ? "Deactivate" : "Activate"}
                  </Button>
                  <Button variant="secondary" type="submit" disabled={busy} onClick={() => void open(plugin.name)}>
                    Configure
                  </Button>
                  <Button variant="secondary" type="submit"
                    disabled={busy}
                    onClick={async () => {
                      if (await askConfirmation(`Uninstall ${plugin.name}? Its directory is deleted.`))
                        void run(() => uninstallPlugin(plugin.name), "Plugin uninstalled.");
                    }}
                  >
                    Uninstall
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
                {detail.name} {detail.version} · {detail.status}
              </SectionTitle>
              <Button variant="secondary" type="submit" onClick={() => setDetail(null)}>
                Close
              </Button>
            </div>
            <p className="break-all text-ink-muted">{detail.pluginDir}</p>
            {detail.errorMessage && <p className="text-feedback-danger-foreground">{detail.errorMessage}</p>}
            {Object.keys(detail.configSchema).length === 0 && (
              <p className="text-ink-muted">This plugin declares no configuration.</p>
            )}
            {Object.entries(detail.configSchema).map(([key, field]) => (
              <FieldLabel key={key} className="flex flex-col gap-1">
                <span className="text-foreground">
                  {key}
                  {field.description ? ` — ${field.description}` : ""}
                </span>
                {field.type === "select" || field.type === "boolean" ? (
                  <SelectField
                    value={draft[key] ?? ""}
                    onChange={(event) => setDraft({ ...draft, [key]: event.target.value })}
                  >
                    <option value="" />
                    {(field.type === "boolean" ? ["true", "false"] : (field.enum ?? [])).map((option) => (
                      <option key={option} value={option}>
                        {option}
                      </option>
                    ))}
                  </SelectField>
                ) : (
                  <TextInput
                    type={field.type === "number" ? "number" : "text"}
                    min={field.min}
                    max={field.max}
                    value={draft[key] ?? ""}
                    onChange={(event) => setDraft({ ...draft, [key]: event.target.value })}
                  />
                )}
              </FieldLabel>
            ))}
            {Object.keys(detail.configSchema).length > 0 && (
              <Button variant="secondary" type="submit" disabled={busy} onClick={() => void saveConfig(detail)}>
                Save configuration
              </Button>
            )}
          </Surface>
        )}
      </section>

      <section className="flex flex-col gap-2">
        <SectionTitle className="text-foreground">Install from a directory</SectionTitle>
        <p className="text-sm text-ink-muted">
          An absolute path on the server holding a plugin.json (or plugin subdirectories). The plugin
          is copied into the plugin directory; a newer version upgrades the installed one.
        </p>
        <div className="flex gap-2">
          <TextInput
            placeholder="/path/to/plugin"
            value={directory}
            onChange={(event) => setDirectory(event.target.value)}
          />
          <Button variant="secondary" type="submit"
            disabled={busy || !directory.trim()}
            onClick={() =>
              void run(async () => {
                await installPlugin(directory.trim());
                setDirectory("");
              }, "Plugin installed.")
            }
          >
            Install
          </Button>
        </div>
      </section>

      <section className="flex flex-col gap-2">
        <div className="flex items-center gap-3">
          <SectionTitle className="text-foreground">Marketplace</SectionTitle>
          <Button variant="secondary" type="submit"
            disabled={busy}
            onClick={() => void run(async () => setMarket(await listMarketplace()), "")}
          >
            Browse
          </Button>
        </div>
        {market && (
          <ul className="text-sm">
            {market.map((entry) => (
              <li key={entry.name}>
                <span className="text-foreground">{entry.name}</span> {entry.version} —{" "}
                <span className="text-ink-muted">{entry.description}</span>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
