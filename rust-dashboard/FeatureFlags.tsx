import { useEffect, useRef, useState } from "react";
import { alertDialog, alertDialogActions } from "@reddb-io/design-system/base/recipes";
import {
  Badge,
  Button,
  Card,
  DataTable,
  Dialog,
  Disclosure,
  DisclosureContent,
  DisclosureSummary,
  EmptyState,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  Tabs,
  TextArea,
  TextInput,
} from "./components";
import {
  clearFlags,
  editAlias,
  editFlag,
  editVisibility,
  parseBlocked,
  readAliases,
  readFeaturePanel,
  readMetrics,
  type AliasSettings,
  type AliasValue,
  type DiscoveryMetrics,
  type FeatureFlag,
  type FeaturePanel,
  type Visibility,
} from "./api/featureFlags";

const sections = [
  { id: "flags", label: "Flags" },
  { id: "catalog", label: "Catalog" },
  { id: "discovery", label: "Claude Code" },
] as const;
type Section = (typeof sections)[number]["id"];
const sources = { default: "Default", db: "Database", env: "Environment" };
const discovery = "EXPOSE_CC_DISCOVERY_ALIASES";
const hints: Record<string, string> = {
  RADAR_ENABLED: "Show Radar and allow feed sync. Sync has its own opt-in.",
  MODEL_CATALOG_INCLUDE_NAMES: "Include display names alongside model IDs in /v1/models.",
  MODELS_CATALOG_PREFIX_MODE: "Use short provider aliases, canonical IDs or both (dual).",
  EXPOSE_CC_DISCOVERY_ALIASES:
    "List Claude Code aliases for eligible models. All clients see the extra entries.",
  NO_THINKING_ALIAS_ENABLED: "List and accept no-think/ aliases for compatible models.",
  OMNIROUTE_DISABLE_THINKING_LEVEL_VARIANTS:
    "Hide effort variants when the base model is visible. Existing IDs still work.",
};

function enabled(value?: string) {
  return value === "true" || value === "1" || value === "yes";
}

function message(error: unknown) {
  return error instanceof Error ? error.message : "The request failed. Please try again.";
}

interface Actions {
  busy: boolean;
  run: (change: () => Promise<string>) => Promise<void>;
}

function Flags({
  panel,
  update,
  busy,
  run,
}: Actions & {
  panel: FeaturePanel;
  update: (panel: FeaturePanel) => void;
}) {
  const [search, setSearch] = useState("");
  const [confirm, setConfirm] = useState(false);
  const count = Object.keys(panel.overrides).length;
  const visible = panel.flags.filter((item) =>
    [item.key, item.label, item.description].some((text) =>
      text.toLowerCase().includes(search.trim().toLowerCase())
    )
  );

  function change(item: FeatureFlag, next?: string) {
    void run(async () => {
      const result = await editFlag(item.key, panel.overrides[item.key], next);
      const overrides = { ...panel.overrides };
      if (next === undefined) delete overrides[item.key];
      else overrides[item.key] = next;
      update({
        ...panel,
        overrides,
        flags: panel.flags.map((row) => (row.key === item.key ? { ...row, ...result } : row)),
      });
      const action = next === undefined ? "reset" : "updated";
      return `${item.label} ${action}.${result.requiresRestart ? " Restart the router to apply it." : ""}`;
    });
  }

  function reset() {
    setConfirm(false);
    void run(async () => {
      const cleared = await clearFlags(panel.overrides);
      update(await readFeaturePanel());
      return `Reset ${cleared} flag override${cleared === 1 ? "" : "s"}.`;
    });
  }

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-3">
        <div className="min-w-0 flex-1 sm:max-w-sm">
          <TextInput
            type="search"
            placeholder="Search flags"
            aria-label="Search flags"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
        </div>
        <span className="text-sm text-ink-muted">
          {count} saved override{count === 1 ? "" : "s"}
        </span>
        <Button
          variant="secondary"
          size="sm"
          icon="restart_alt"
          onClick={() => setConfirm(true)}
          disabled={!count || busy}
        >
          Reset all
        </Button>
      </div>
      {!visible.length && <EmptyState>No matching flags</EmptyState>}
      <div className="grid min-w-0 gap-4 lg:grid-cols-2">
        {visible.map((item) => {
          const locked = item.key === discovery && item.source === "env";
          const saved = Object.hasOwn(panel.overrides, item.key);
          const controlId = `flag-${item.key}`;
          const status = (value: string) =>
            item.type === "enum" ? value : enabled(value) ? "On" : "Off";
          return (
            <Card
              key={item.key}
              title={item.label}
              className="min-w-0"
              action={
                <Badge variant={item.source === "db" ? "primary" : "outline"}>
                  {sources[item.source]}
                </Badge>
              }
            >
              <div className="space-y-3">
                <p className="break-all font-mono text-xs text-ink-muted">{item.key}</p>
                <p className="text-sm">{hints[item.key] ?? item.description}</p>
                {locked && (
                  <p className="text-sm text-ink-muted">The environment forces this flag on.</p>
                )}
                <div className="flex flex-wrap items-center gap-3">
                  {item.type === "boolean" ? (
                    <FieldLabel className="flex items-center gap-2">
                      <TextInput
                        type="checkbox"
                        id={controlId}
                        aria-label={item.label}
                        checked={enabled(item.effectiveValue)}
                        disabled={busy || locked}
                        onChange={(event) => change(item, String(event.target.checked))}
                      />
                      {status(item.effectiveValue)}
                    </FieldLabel>
                  ) : (
                    <div className="min-w-0 sm:w-40">
                      <SelectField
                        id={controlId}
                        aria-label={item.label}
                        value={item.effectiveValue}
                        disabled={busy}
                        onChange={(event) => change(item, event.target.value)}
                      >
                        {item.enumValues?.map((value) => (
                          <option key={value} value={value}>
                            {value}
                          </option>
                        ))}
                      </SelectField>
                    </div>
                  )}
                  <span className="text-xs text-ink-muted">
                    Default {status(item.defaultValue)}
                  </span>
                  {item.requiresRestart && <Badge>Restart required</Badge>}
                  <Button
                    size="sm"
                    variant="ghost"
                    className="ms-auto"
                    disabled={busy || !saved}
                    aria-label={`Reset ${item.label}`}
                    onClick={() => change(item)}
                  >
                    Reset
                  </Button>
                </div>
              </div>
            </Card>
          );
        })}
      </div>
      {confirm && (
        <Dialog
          role="alertdialog"
          aria-labelledby="reset-heading"
          className={alertDialog()}
          onDismiss={() => setConfirm(false)}
        >
          <SectionTitle id="reset-heading">Reset all saved flags?</SectionTitle>
          <p className="mt-3 text-sm">
            Flags will use environment values or defaults. Catalog filters and Claude Code overrides
            will stay unchanged.
          </p>
          <div className={alertDialogActions()}>
            <Button variant="secondary" autoFocus onClick={() => setConfirm(false)}>
              Cancel
            </Button>
            <Button variant="danger" onClick={reset}>
              Confirm
            </Button>
          </div>
        </Dialog>
      )}
    </div>
  );
}

function Catalog({
  settings,
  update,
  run,
  busy,
}: Actions & {
  settings: Visibility;
  update: (settings: Visibility) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const stored = settings.blocked_providers.join("\n");
  const providers = parseBlocked(draft ?? stored);
  function save<K extends keyof Visibility>(key: K, value: Visibility[K]) {
    void run(async () => {
      const current = await editVisibility(key, settings[key], value);
      update({ ...settings, [key]: current });
      if (key === "blocked_providers") setDraft(null);
      return "Catalog visibility updated.";
    });
  }
  return (
    <div className="grid min-w-0 items-start gap-4 lg:grid-cols-2">
      <Card
        title="Model visibility"
        icon="tune"
        subtitle="These filters affect discovery. Use key permissions to restrict access."
      >
        <div className="space-y-5">
          {(
            [
              [
                "hide_paid_models",
                "Hide paid models",
                "Only list models with evidence of free access.",
              ],
              [
                "hide_auto_combos",
                "Hide automatic combos",
                "Hide auto and auto/* entries from the catalog.",
              ],
            ] as const
          ).map(([key, label, hint]) => (
            <div key={key}>
              <FieldLabel className="flex items-center gap-2">
                <TextInput
                  type="checkbox"
                  checked={settings[key]}
                  disabled={busy}
                  onChange={(event) => save(key, event.target.checked)}
                />
                {label}
              </FieldLabel>
              <p className="ms-6 mt-1 text-sm text-ink-muted">{hint}</p>
            </div>
          ))}
        </div>
      </Card>
      <Card
        title="Blocked providers"
        icon="shield"
        subtitle="Enter one provider ID or alias per line. Clear the list to show all providers."
      >
        <form
          className="space-y-3"
          onSubmit={(event) => {
            event.preventDefault();
            save("blocked_providers", providers);
          }}
        >
          <TextArea
            aria-label="Blocked providers"
            placeholder="openrouter"
            rows={5}
            disabled={busy}
            value={draft ?? stored}
            onChange={(event) => setDraft(event.target.value)}
          />
          <div className="flex flex-wrap items-center gap-2">
            <Button type="submit" icon="save" disabled={busy || draft === null || draft === stored}>
              Save blocked providers
            </Button>
            {draft !== null && (
              <Button type="button" variant="ghost" disabled={busy} onClick={() => setDraft(null)}>
                Discard
              </Button>
            )}
          </div>
        </form>
      </Card>
    </div>
  );
}

function Metrics() {
  const [data, setData] = useState<DiscoveryMetrics | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    readMetrics(controller.signal).then(
      (value) => {
        if (!controller.signal.aborted) setData(value);
      },
      (cause) => {
        if (!controller.signal.aborted) setError(message(cause));
      }
    );
    return () => controller.abort();
  }, []);
  if (error) return <Feedback>{error}</Feedback>;
  if (!data) return <LoadingStatus>Loading discovery metrics…</LoadingStatus>;
  const counts = Object.entries(data.byModel).sort((a, b) => b[1] - a[1]);
  return (
    <Card title="Discovery metrics" icon="query_stats" subtitle="Recorded across the router.">
      <dl className="grid grid-cols-2 gap-3">
        {(
          [
            ["Discovery hits", data.discoveryHits],
            ["Alias requests", data.aliasRequests],
          ] as const
        ).map(([name, count]) => (
          <div key={name} className="min-w-0">
            <dt className="text-sm text-ink-muted">{name}</dt>
            <dd className="break-words text-xl font-semibold tabular-nums">
              {count.toLocaleString()}
            </dd>
          </div>
        ))}
      </dl>
      {counts.length > 0 && (
        <Disclosure className="mt-4">
          <DisclosureSummary>Requests by model</DisclosureSummary>
          <DisclosureContent>
            <DataTable aria-label="Alias requests by model">
              <TableHeader>
                <TableRow>
                  <TableHeading>Model</TableHeading>
                  <TableHeading>Requests</TableHeading>
                </TableRow>
              </TableHeader>
              <tbody>
                {counts.map(([name, count]) => (
                  <TableRow key={name}>
                    <TableCell className="break-all">{name}</TableCell>
                    <TableCell>{count.toLocaleString()}</TableCell>
                  </TableRow>
                ))}
              </tbody>
            </DataTable>
          </DisclosureContent>
        </Disclosure>
      )}
    </Card>
  );
}

function Override({
  label,
  id,
  value,
  disabled,
  change,
}: {
  label: string;
  id?: string;
  value: AliasValue;
  disabled: boolean;
  change: (setting: AliasValue) => void;
}) {
  return (
    <SelectField
      aria-label={label}
      id={id}
      value={value ?? "inherit"}
      disabled={disabled}
      onChange={(event) => {
        const next = event.target.value;
        change(next === "on" || next === "off" ? next : null);
      }}
    >
      <option value="inherit">Inherit</option>
      <option value="on">On</option>
      <option value="off">Off</option>
    </SelectField>
  );
}

function Discovery({
  panel,
  update,
  busy,
  run,
}: Actions & {
  panel: FeaturePanel;
  update: (panel: FeaturePanel) => void;
}) {
  const [provider, setProvider] = useState("");
  const [settings, setSettings] = useState<AliasSettings | null>(null);
  const [model, setModel] = useState("");
  const [choice, setChoice] = useState<"on" | "off">("on");
  const global = enabled(panel.flags.find((row) => row.key === discovery)?.effectiveValue);
  function load(id: string) {
    setProvider(id);
    setSettings(null);
    setModel("");
    void run(async () => {
      setSettings(await readAliases(id));
      return "";
    });
  }
  function save(id: string | undefined, previous: AliasValue, value: AliasValue) {
    void run(async () => {
      const result = await editAlias(provider, id, previous, value);
      setSettings(result);
      if (id && id === model.trim()) setModel("");
      const providers = new Set(panel.providers);
      if (result.provider || Object.keys(result.models).length) providers.add(provider);
      else providers.delete(provider);
      update({ ...panel, providers: [...providers].sort() });
      return value === null ? "Override removed." : "Claude Code override saved.";
    });
  }
  return (
    <div className="grid min-w-0 items-start gap-4 xl:grid-cols-2">
      <Card
        title="Discovery aliases"
        icon="terminal"
        className="min-w-0"
        subtitle="Model overrides take priority over provider overrides, then the global flag."
        action={<Badge>Global {global ? "on" : "off"}</Badge>}
      >
        <div className="space-y-4">
          <form
            className="flex flex-wrap items-end gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              load(provider.trim());
            }}
          >
            <div className="min-w-0 flex-1">
              <FieldLabel htmlFor="cc-provider">Provider ID</FieldLabel>
              <TextInput
                id="cc-provider"
                className="mt-1"
                placeholder="openrouter"
                value={provider}
                autoComplete="off"
                disabled={busy}
                onChange={(event) => {
                  setProvider(event.target.value);
                  setSettings(null);
                }}
              />
            </div>
            <Button type="submit" disabled={busy || !provider.trim()}>
              Load provider
            </Button>
          </form>
          {panel.providers.length > 0 && (
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs text-ink-muted">Saved providers</span>
              {panel.providers.map((key) => (
                <Button
                  key={key}
                  variant="secondary"
                  size="sm"
                  disabled={busy}
                  className="max-w-full"
                  onClick={() => load(key)}
                >
                  <span className="truncate">{key}</span>
                </Button>
              ))}
            </div>
          )}
          {settings && (
            <>
              <div className="space-y-2">
                <FieldLabel htmlFor="cc-provider-override">Provider override</FieldLabel>
                <Override
                  id="cc-provider-override"
                  label="Provider override"
                  value={settings.provider}
                  disabled={busy}
                  change={(value) => save(undefined, settings.provider, value)}
                />
              </div>
              <SectionTitle as="h4">Model overrides</SectionTitle>
              {Object.entries(settings.models).map(([id, value]) => (
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 sm:items-center" key={id}>
                  <span className="break-all font-mono text-sm">{id}</span>
                  <Override
                    label={`Override for ${id}`}
                    value={value}
                    disabled={busy}
                    change={(next) => save(id, value, next)}
                  />
                </div>
              ))}
              <form
                className="space-y-3"
                onSubmit={(event) => {
                  event.preventDefault();
                  save(model.trim(), null, choice);
                }}
              >
                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="min-w-0">
                    <FieldLabel htmlFor="cc-model">Model ID</FieldLabel>
                    <TextInput
                      id="cc-model"
                      className="mt-1"
                      placeholder="vendor/model"
                      maxLength={200}
                      disabled={busy}
                      value={model}
                      onChange={(event) => setModel(event.target.value)}
                    />
                  </div>
                  <div className="min-w-0">
                    <FieldLabel htmlFor="cc-new-override">New model override</FieldLabel>
                    <SelectField
                      id="cc-new-override"
                      aria-label="New model override"
                      value={choice}
                      disabled={busy}
                      onChange={(event) => setChoice(event.target.value === "on" ? "on" : "off")}
                    >
                      <option value="on">On</option>
                      <option value="off">Off</option>
                    </SelectField>
                  </div>
                </div>
                {Object.hasOwn(settings.models, model.trim()) && (
                  <Feedback tone="warning">Edit the existing override above.</Feedback>
                )}
                <Button
                  type="submit"
                  disabled={busy || !model.trim() || Object.hasOwn(settings.models, model.trim())}
                >
                  Add override
                </Button>
              </form>
            </>
          )}
        </div>
      </Card>
      <Metrics />
    </div>
  );
}

export default function FeatureFlags() {
  const [section, setSection] = useState<Section>("flags");
  const [panel, setPanel] = useState<FeaturePanel | null>(null);
  const [revision, setRevision] = useState(0);
  const [finished, setFinished] = useState(-1);
  const [saving, setSaving] = useState(false);
  const writing = useRef(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const loading = revision !== finished;
  const busy = loading || saving;

  useEffect(() => {
    const controller = new AbortController();
    readFeaturePanel(controller.signal).then(
      (next) => {
        if (controller.signal.aborted) return;
        setPanel(next);
        setFinished(revision);
      },
      (cause) => {
        if (controller.signal.aborted) return;
        setPanel(null);
        setError(message(cause));
        setFinished(revision);
      }
    );
    return () => controller.abort();
  }, [revision]);

  function clearMessages() {
    setError("");
    setNotice("");
  }
  async function run(change: () => Promise<string>) {
    if (writing.current || loading) return;
    writing.current = true;
    setSaving(true);
    clearMessages();
    try {
      setNotice(await change());
    } catch (cause) {
      setError(message(cause));
    } finally {
      writing.current = false;
      setSaving(false);
    }
  }
  return (
    <section className="min-w-0 space-y-5 p-4 sm:p-6">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <PageTitle>Feature flags</PageTitle>
          <p className="mt-1 text-sm text-ink-muted">
            Manage runtime options and model discovery across the router.
          </p>
        </div>
        <Button
          variant="secondary"
          icon="restart_alt"
          disabled={busy}
          onClick={() => {
            clearMessages();
            setRevision((current) => current + 1);
          }}
        >
          Refresh
        </Button>
      </div>
      {loading && <LoadingStatus>Loading feature flags…</LoadingStatus>}
      {error && <Feedback>{error}</Feedback>}
      {notice && <Feedback tone="success">{notice}</Feedback>}
      {panel && !loading && (
        <Tabs<Section>
          label="Feature settings"
          items={sections}
          value={section}
          disabled={busy}
          onValueChange={(next) => {
            clearMessages();
            setSection(next);
          }}
        >
          {section === "flags" && <Flags panel={panel} update={setPanel} run={run} busy={busy} />}
          {section === "catalog" && (
            <Catalog
              settings={panel.visibility}
              update={(visibility) => setPanel({ ...panel, visibility })}
              run={run}
              busy={busy}
            />
          )}
          {section === "discovery" && (
            <Discovery panel={panel} update={setPanel} run={run} busy={busy} />
          )}
        </Tabs>
      )}
    </section>
  );
}
