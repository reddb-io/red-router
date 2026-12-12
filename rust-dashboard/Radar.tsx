import { useEffect, useState, type FormEvent } from "react";
import { useDashboardDialogs } from "./DashboardDialogs";
import { rustManagementJson } from "./api/browserClient";
import {
  createRadarApi,
  externalLink,
  feeds,
  matchesModel,
  modelKey,
  validSupporterKey,
  type ActiveRadar,
  type FeedContent,
  type LocalModel,
  type ManualSync,
  type ModelId,
  type RadarModel,
  type RadarView,
  type SyncResult,
} from "./api/radar";
import {
  Badge,
  Button,
  Card,
  DataTable,
  Dialog,
  EmptyState,
  Feedback,
  FieldLabel,
  Link,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  Tabs,
  TextInput,
} from "./components";

const api = createRadarApi(rustManagementJson);
const tabs = [
  { id: "catalog", label: "Catalog" },
  { id: "local", label: "Local edits" },
  { id: "feeds", label: "Feeds" },
  { id: "settings", label: "Settings" },
] as const;
type Tab = (typeof tabs)[number]["id"];

const titles = { catalog: "Catalog", referrals: "Referrals", offers: "Offers", intel: "Intel" };
const field = "flex min-w-0 flex-col gap-1 text-sm";
const muted = "text-sm text-ink-muted";
const count = (n: number) => n.toLocaleString("en");
const pageSize = 12;

function when(value?: string | null) {
  if (!value || !Number.isFinite(Date.parse(value))) return "Unknown";
  return new Date(value).toLocaleString("en", { dateStyle: "medium", timeStyle: "short" });
}

function SettingsPanel({
  view,
  busy,
  change,
  disable,
}: {
  view: ActiveRadar;
  busy: boolean;
  change: (key: string | null) => void;
  disable: () => void;
}) {
  const { hasSupporterKey, supporterKeyMasked, contributorClaimUrl, supporterPlansUrl } =
    view.settings;
  const [invalid, setInvalid] = useState(false);

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    const key = String(new FormData(form).get("supporterKey") ?? "").trim();
    form.reset();
    setInvalid(!validSupporterKey(key));
    if (validSupporterKey(key)) change(key);
  }

  return (
    <div className="grid min-w-0 gap-4 lg:grid-cols-2">
      <Card title="Supporter access" icon="vpn_key">
        <div className="space-y-4">
          <p className={muted}>
            {hasSupporterKey
              ? "Saved key" + (supporterKeyMasked ? " · " + supporterKeyMasked : "") + ". "
              : ""}
            Offers and Intel require a supporter key. Saving or removing a key clears all four feed
            caches.
          </p>
          <form className="space-y-3" method="post" onSubmit={submit}>
            <FieldLabel className={field}>
              Supporter key
              <TextInput
                type="password"
                name="supporterKey"
                required
                autoComplete="new-password"
                placeholder="omr_…"
                spellCheck={false}
                autoCapitalize="none"
                disabled={busy}
                aria-invalid={invalid}
                onChange={() => setInvalid(false)}
              />
            </FieldLabel>
            {invalid && (
              <Feedback>Enter omr_ followed by 40 lowercase hexadecimal characters.</Feedback>
            )}
            <div className="flex flex-wrap gap-2">
              <Button type="submit" disabled={busy}>
                {hasSupporterKey ? "Replace key" : "Save key"}
              </Button>
              {hasSupporterKey && (
                <Button type="button" variant="danger" disabled={busy} onClick={() => change(null)}>
                  Remove key
                </Button>
              )}
            </div>
          </form>
          <div className="flex flex-wrap gap-4 text-sm">
            {contributorClaimUrl && (
              <Link href={contributorClaimUrl} target="_blank" rel="noopener noreferrer">
                Claim contributor access
              </Link>
            )}
            {supporterPlansUrl && (
              <Link href={supporterPlansUrl} target="_blank" rel="noopener noreferrer">
                Supporter plans
              </Link>
            )}
          </div>
        </div>
      </Card>
      <Card title="Instance settings" icon="settings">
        <div className="space-y-4">
          <p className={muted}>
            Disabling Radar pauses updates and turns off the feature for this instance. It keeps
            local edits and the saved key.
          </p>
          <div className="flex flex-wrap items-center gap-4">
            <Button variant="danger" disabled={busy} onClick={disable}>
              Disable Radar
            </Button>
            <Link href="/dashboard/settings/feature-flags">Feature flags</Link>
          </div>
        </div>
      </Card>
    </div>
  );
}

interface Selection {
  id: ModelId;
  model?: RadarModel;
  local?: LocalModel;
}

type EditAction =
  { type: "save"; name: string; enabled: boolean | null } | { type: "reset" | "hide" | "restore" };

function EditModel({
  item,
  busy,
  error,
  dismiss,
  commit,
}: {
  item: Selection;
  busy: boolean;
  error: string;
  dismiss: () => void;
  commit: (action: EditAction) => void;
}) {
  const { model, local, id } = item;
  const [name, setName] = useState(local?.displayName ?? "");
  const [state, setState] = useState(
    local?.enabled == null ? "inherit" : local.enabled ? "enabled" : "disabled"
  );
  const blocked = model?.disabledBy === "radar";
  const hasChanges = local?.enabled != null || local?.displayName != null;
  const limits = Object.entries(model?.limits ?? {}).filter(
    ([, value]) => typeof value === "number"
  );
  const capabilities = Object.entries(model?.capabilities ?? {}).filter(
    ([, value]) => value === true
  );
  return (
    <Dialog size="lg" onDismiss={dismiss} aria-labelledby="radar-edit-title" busy={busy}>
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          commit({ type: "save", name, enabled: state === "inherit" ? null : state === "enabled" });
        }}
      >
        <header>
          <SectionTitle id="radar-edit-title">Edit model</SectionTitle>
          <p className="break-all text-sm text-ink-muted">{modelKey(id)}</p>
        </header>
        {model && (
          <div className="flex flex-wrap gap-2">
            <Badge>{model.freeType.replaceAll("-", " ")}</Badge>
            {model.contextWindow != null && (
              <Badge>{count(model.contextWindow)} context tokens</Badge>
            )}
            {capabilities.map(([feature]) => (
              <Badge key={feature}>{feature}</Badge>
            ))}
            {limits.map(([unit, value]) => (
              <Badge key={unit}>
                {count(Number(value))} {unit.toUpperCase()}
              </Badge>
            ))}
            {model.tos && <Badge>Terms · {model.tos}</Badge>}
          </div>
        )}
        {error && <Feedback>{error}</Feedback>}
        {blocked && (
          <Feedback tone="warning">
            Radar disabled this model. A local setting cannot re-enable it.
          </Feedback>
        )}
        <FieldLabel className={field}>
          Display name
          <TextInput
            placeholder={model?.displayName || id.modelId}
            maxLength={160}
            value={name}
            disabled={busy}
            onChange={(event) => setName(event.target.value)}
          />
        </FieldLabel>
        <FieldLabel className={field}>
          Availability
          <SelectField
            value={state}
            onChange={(event) => setState(event.target.value)}
            disabled={busy}
          >
            <option value="inherit">Use catalog default</option>
            <option value="enabled" disabled={blocked}>
              Enabled
            </option>
            <option value="disabled">Disabled</option>
          </SelectField>
        </FieldLabel>
        <p className={muted}>
          Leave the name blank to use the catalog name. You can restore hidden models from Local
          edits.
        </p>
        <div className="flex flex-wrap items-center gap-2">
          <Button type="submit" disabled={busy}>
            Save changes
          </Button>
          <Button type="button" variant="secondary" disabled={busy} onClick={dismiss}>
            Cancel
          </Button>
          {hasChanges && (
            <Button
              type="button"
              variant="ghost"
              disabled={busy}
              onClick={() => commit({ type: "reset" })}
            >
              Reset overrides
            </Button>
          )}
          <Button
            type="button"
            variant={local?.tombstoned ? "secondary" : "danger"}
            disabled={busy}
            onClick={() => commit({ type: local?.tombstoned ? "restore" : "hide" })}
          >
            {local?.tombstoned ? "Restore model" : "Hide model"}
          </Button>
        </div>
      </form>
    </Dialog>
  );
}

function Models({
  view,
  localOnly,
  busy,
  edit,
  restore,
}: {
  view: ActiveRadar;
  localOnly: boolean;
  busy: boolean;
  edit: (selection: Selection) => void;
  restore: (id: ModelId) => void;
}) {
  const [query, setQuery] = useState("");
  const [provider, setProvider] = useState("");
  const [page, setPage] = useState(0);
  const models = new Map(view.models.map((model) => [modelKey(model), model]));
  const local = new Map(view.local.map((row) => [modelKey(row), row]));
  const items = localOnly ? view.local : view.models;
  const providers = [...new Set(items.map((item) => item.provider))].sort();
  const currentProvider = providers.includes(provider) ? provider : "";
  const results = items.filter(
    (item) => (!currentProvider || item.provider === currentProvider) && matchesModel(item, query)
  );
  const current = Math.min(page, Math.max(0, Math.ceil(results.length / pageSize) - 1));
  const start = current * pageSize;
  return (
    <div className="min-w-0 space-y-4">
      <div className="grid items-end gap-3 sm:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
        <FieldLabel className={field}>
          Search models
          <TextInput
            type="search"
            placeholder="Name, model ID or provider"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setPage(0);
            }}
          />
        </FieldLabel>
        <FieldLabel className={field}>
          Provider
          <SelectField
            value={currentProvider}
            onChange={(event) => {
              setProvider(event.target.value);
              setPage(0);
            }}
          >
            <option value="">All providers</option>
            {providers.map((name) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </SelectField>
        </FieldLabel>
      </div>
      {!view.caches.catalog.available && (
        <p className={muted}>
          Local edits take effect when a verified catalog is cached. The bundled catalog stays
          unchanged.
        </p>
      )}
      {results.length ? (
        <>
          <DataTable
            className="w-full text-left text-sm"
            aria-label={localOnly ? "Local model edits" : "Radar catalog"}
          >
            <TableHeader>
              <TableRow>
                <TableHeading>Model</TableHeading>
                <TableHeading>{localOnly ? "Name override" : "Free budget"}</TableHeading>
                <TableHeading>Availability</TableHeading>
                <TableHeading>Actions</TableHeading>
              </TableRow>
            </TableHeader>
            <tbody>
              {results.slice(start, start + pageSize).map((item) => {
                const key = modelKey(item);
                const model = models.get(key);
                const state = local.get(key);
                const budget = model?.monthlyTokens
                  ? count(model.monthlyTokens) + " tokens / month"
                  : model?.creditTokens
                    ? count(model.creditTokens) + " credits"
                    : model?.freeType.replaceAll("-", " ");
                const status = localOnly
                  ? state?.tombstoned
                    ? "Hidden"
                    : state?.enabled == null
                      ? "Default"
                      : state.enabled
                        ? "Enabled"
                        : "Disabled"
                  : model?.disabledBy === "radar"
                    ? "Disabled by Radar"
                    : model?.enabled === false
                      ? "Disabled"
                      : "Enabled";
                return (
                  <TableRow key={key}>
                    <TableCell className="min-w-44 max-w-80 break-words">
                      <div className="font-medium">{item.displayName || item.modelId}</div>
                      <div className="break-all text-xs text-ink-muted">{key}</div>
                    </TableCell>
                    <TableCell>
                      {localOnly ? state?.displayName || "Default" : budget}
                      {!localOnly && model?.poolKey && (
                        <div className="text-xs text-ink-muted">Shared pool</div>
                      )}
                    </TableCell>
                    <TableCell>
                      <div className="flex flex-wrap gap-1">
                        <Badge>{status}</Badge>
                        {!localOnly && state && (
                          <Badge variant="outline">
                            {view.caches.catalog.available ? "Local" : "Pending sync"}
                          </Badge>
                        )}
                      </div>
                    </TableCell>
                    <TableCell>
                      <div className="flex flex-wrap gap-1">
                        <Button
                          size="sm"
                          variant="secondary"
                          aria-label={"Edit " + key}
                          disabled={busy}
                          onClick={() => edit({ id: item, model, local: state })}
                        >
                          Edit
                        </Button>
                        {localOnly && state?.tombstoned && (
                          <Button
                            variant="ghost"
                            size="sm"
                            aria-label={"Restore " + key}
                            onClick={() => restore(item)}
                            disabled={busy}
                          >
                            Restore
                          </Button>
                        )}
                      </div>
                    </TableCell>
                  </TableRow>
                );
              })}
            </tbody>
          </DataTable>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className={muted}>
              {start + 1}–{Math.min(start + pageSize, results.length)} of {count(results.length)}
            </span>
            <div className="flex gap-2">
              <Button
                size="sm"
                variant="secondary"
                icon="chevron_left"
                disabled={!current}
                onClick={() => setPage(current - 1)}
              >
                Previous
              </Button>
              <Button
                size="sm"
                variant="secondary"
                iconRight="chevron_right"
                disabled={start + pageSize >= results.length}
                onClick={() => setPage(current + 1)}
              >
                Next
              </Button>
            </div>
          </div>
        </>
      ) : (
        <EmptyState>
          {localOnly && !items.length ? "No local edits yet." : "No models match these filters."}
        </EmptyState>
      )}
    </div>
  );
}

function offerBenefit(
  benefit: Extract<FeedContent, { type: "offers" }>["offers"][number]["benefit"]
) {
  if (benefit.kind === "percent_off") return benefit.basisPoints / 100 + "% off";
  if (benefit.kind === "trial_days") return benefit.days + (benefit.days === 1 ? " day" : " days");
  const money = new Intl.NumberFormat("en", { style: "currency", currency: benefit.currency });
  return (
    money.format(benefit.amountMinor / 10 ** (money.resolvedOptions().maximumFractionDigits ?? 2)) +
    " credit"
  );
}

function FeedItems({ content }: { content: FeedContent }) {
  const [limit, setLimit] = useState(20);
  const more = (total: number) =>
    total > limit && (
      <Button variant="secondary" size="sm" onClick={() => setLimit(limit + 20)}>
        Show more
      </Button>
    );
  if (content.type === "intel") {
    return content.rankings.length ? (
      <div className="space-y-3">
        <DataTable className="w-full text-left text-sm" aria-label="Intel rankings">
          <TableHeader>
            <TableRow>
              <TableHeading>Rank</TableHeading>
              <TableHeading>Model</TableHeading>
              <TableHeading>Category</TableHeading>
              <TableHeading>Elo</TableHeading>
              <TableHeading>Matches</TableHeading>
            </TableRow>
          </TableHeader>
          <tbody>
            {content.rankings.slice(0, limit).map((row, index) => (
              <TableRow key={index}>
                <TableCell>{row.rank}</TableCell>
                <TableCell className="break-all">{modelKey(row)}</TableCell>
                <TableCell>{row.category}</TableCell>
                <TableCell>{row.rating}</TableCell>
                <TableCell>{count(row.matches)}</TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
        {more(content.rankings.length)}
      </div>
    ) : (
      <EmptyState>No rankings are cached.</EmptyState>
    );
  }
  const entries =
    content.type === "offers" ? content.offers : [...content.fixed, ...content.campaigns];
  if (!entries.length)
    return (
      <EmptyState>
        {content.type === "offers" ? "No active offers." : "No referrals are cached."}
      </EmptyState>
    );
  return (
    <div className="space-y-3">
      <div className="grid gap-3 lg:grid-cols-2">
        {entries.slice(0, limit).map((entry, index) => {
          const link = externalLink(entry.url);
          const expired = entry.validUntil && Date.parse(entry.validUntil) <= Date.now();
          return (
            <Card key={index} title={entry.provider}>
              <div className="space-y-2 break-words text-sm">
                {"benefit" in entry ? (
                  <>
                    <p className="font-medium">{entry.title.en}</p>
                    <p>{entry.description.en}</p>
                    <p className={muted}>{entry.conditions.en}</p>
                    <div className="flex flex-wrap gap-2">
                      <Badge>{entry.partner ? "Partner" : "Official"}</Badge>
                      <Badge variant="primary">{offerBenefit(entry.benefit)}</Badge>
                    </div>
                  </>
                ) : (
                  <>
                    <Badge>
                      {index < (content.type === "referrals" ? content.fixed.length : 0)
                        ? "Fixed"
                        : "Campaign"}
                    </Badge>
                    {entry.requiredAction && <p>{entry.requiredAction}</p>}
                  </>
                )}
                {entry.validUntil && (
                  <p className={muted}>
                    {expired ? "Expired" : "Expires"} {when(entry.validUntil)}
                  </p>
                )}
                {link && !expired && (
                  <Link href={link} target="_blank" rel="noopener noreferrer">
                    Open {new URL(link).hostname}
                  </Link>
                )}
              </div>
            </Card>
          );
        })}
      </div>
      {more(entries.length)}
    </div>
  );
}

function Feeds({
  view,
  busy,
  content,
  load,
  sync,
}: {
  view: ActiveRadar;
  busy: boolean;
  content: FeedContent | null;
  load: (kind: FeedContent["type"]) => void;
  sync: (kind: ManualSync) => void;
}) {
  return (
    <div className="space-y-4">
      <div className="grid min-w-0 gap-3 md:grid-cols-2">
        {feeds.map((kind) => {
          const cache = view.caches[kind];
          const needsKey =
            (kind === "intel" || kind === "offers") && !view.settings.hasSupporterKey;
          return (
            <Card
              key={kind}
              title={titles[kind]}
              icon={
                kind === "intel"
                  ? "query_stats"
                  : kind === "offers"
                    ? "sell"
                    : kind === "catalog"
                      ? "stacks"
                      : "hub"
              }
            >
              <div className="space-y-3 text-sm">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge>
                    {cache.available ? "Verified" : kind === "catalog" ? "Bundled" : "Not cached"}
                  </Badge>
                  {cache.available && <Badge variant="outline">{cache.tier}</Badge>}
                  {needsKey && <span className={muted}>Supporter key required</span>}
                </div>
                {cache.available && (
                  <div className="break-all text-xs text-ink-muted">
                    <p>Updated {when(cache.fetchedAt)}</p>
                    <p>Version {cache.version}</p>
                  </div>
                )}
                {kind === "referrals" && view.settings.optIn && (
                  <p className={muted}>
                    Loading can refresh referrals if the cache is missing or over an hour old.
                  </p>
                )}
                <div className="flex flex-wrap gap-2">
                  {kind !== "referrals" && (
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={busy || needsKey || !view.settings.optIn}
                      onClick={() => sync(kind)}
                    >
                      Sync {kind}
                    </Button>
                  )}
                  {kind !== "catalog" && (
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={
                        busy || (!cache.available && !(kind === "referrals" && view.settings.optIn))
                      }
                      onClick={() => load(kind)}
                    >
                      {kind === "referrals"
                        ? "Load referrals"
                        : kind === "intel"
                          ? "View rankings"
                          : "View offers"}
                    </Button>
                  )}
                </div>
              </div>
            </Card>
          );
        })}
      </div>
      {content && (
        <>
          <SectionTitle>{titles[content.type]}</SectionTitle>
          <FeedItems key={content.type} content={content} />
        </>
      )}
    </div>
  );
}

export default function Radar() {
  const { askConfirmation } = useDashboardDialogs();
  const [view, setView] = useState<RadarView | null>(null);
  const [tab, setTab] = useState<Tab>("catalog");
  const [editing, setEditing] = useState<Selection | null>(null);
  const [content, setContent] = useState<FeedContent | null>(null);
  const [results, setResults] = useState<SyncResult[]>([]);
  const [pending, setPending] = useState("Loading Radar");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const busy = !!pending;
  const active = view?.enabled ? view : null;
  const opted = !!active?.settings.optIn;

  useEffect(() => {
    const controller = new AbortController();
    const signal = controller.signal;
    void api
      .read(signal)
      .then((data) => {
        if (!signal.aborted) setView(data);
      })
      .catch(() => {
        if (!signal.aborted)
          setError("Could not load Radar. Check your administrator session and try again.");
      })
      .finally(() => {
        if (!signal.aborted) setPending("");
      });
    return () => controller.abort();
  }, []);

  async function run(label: string, action?: () => Promise<unknown>, message = "") {
    if (busy) return;
    setPending(label);
    setNotice("");
    setError("");
    setContent(null);
    setResults([]);
    try {
      await action?.();
      setEditing(null);
      setNotice(message);
      try {
        setView(await api.read());
      } catch {
        setView(null);
        setContent(null);
        setError("Could not reload Radar. Reload the view to check the current state.");
      }
    } catch {
      // Keep request data and server errors out of the UI, including keys.
      setError("Radar could not complete the request. Check the settings and try again.");
      // A partial update (for example, pausing before disabling) may
      // already have taken effect even when the last write failed.
      try {
        const current = await api.read();
        setView(current);
        if (!current.enabled) setEditing(null);
      } catch {
        setEditing(null);
        setView(null);
      }
    } finally {
      setPending("");
    }
  }

  async function enable() {
    if (
      !(await askConfirmation(
        "Enable Radar for this instance? A previous opt-in can resume downloads immediately."
      ))
    )
      return;
    await run("Enabling Radar", () => api.setFeature(true));
    setTab("catalog");
  }

  async function disable() {
    if (!(await askConfirmation("Pause updates and disable Radar for everyone on this instance?")))
      return;
    await run("Disabling Radar", async () => {
      if (opted) await api.settings({ optIn: false });
      await api.setFeature(false);
    });
  }

  async function toggleSync() {
    if (
      !opted &&
      !(await askConfirmation(
        "Start downloading signed feeds now and on schedule? The server will send your saved supporter key, if any, to the configured Radar service."
      ))
    )
      return;
    await run(
      "Updating schedule",
      () => api.settings({ optIn: !opted }),
      opted
        ? "New downloads are paused. Cached data remains available."
        : "Sync requested. Reload the view to check for new data."
    );
  }

  async function changeKey(value: string | null) {
    const label = value === null ? "Remove" : active?.settings.hasSupporterKey ? "Replace" : "Save";
    if (
      !(await askConfirmation(
        label + " the supporter key and clear cached feeds? Local edits will be kept."
      ))
    )
      return;
    await run(
      "Updating supporter key",
      () => api.settings({ supporterKey: value }),
      value === null ? "Key removed. Feed caches cleared." : "Key saved. Feed caches cleared."
    );
  }

  function sync(kind: ManualSync) {
    if (!opted) return;
    void run("Syncing " + (kind === "all" ? "feeds" : kind), async () =>
      setResults(await api.sync(kind))
    );
  }

  async function load(kind: FeedContent["type"]) {
    if (
      kind === "referrals" &&
      opted &&
      !(await askConfirmation("Load referrals? The server may contact Radar if a refresh is due."))
    )
      return;
    await run("Loading " + titles[kind], async () => setContent(await api.load(kind)));
  }

  function commit(id: ModelId, action: EditAction) {
    if (action.type === "save") {
      void run(
        "Saving changes",
        () => api.edit(id, action.name, action.enabled),
        "Local settings saved."
      );
    } else if (action.type === "reset") {
      void run(
        "Resetting overrides",
        () => api.reset(id),
        "Name and availability overrides cleared."
      );
    } else {
      const hide = action.type === "hide";
      void run(
        "Updating visibility",
        () => api.hide(id, hide),
        hide ? "Model marked as hidden." : "Model restored."
      );
    }
  }

  return (
    <div className="flex min-w-0 flex-col gap-5">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <PageTitle>Radar</PageTitle>
          <p className={muted}>Explore free model budgets and manage signed catalog updates.</p>
        </div>
        <div className="flex flex-wrap gap-2">
          <Button variant="secondary" disabled={busy} onClick={() => void run("Reloading Radar")}>
            Reload view
          </Button>
          {active && (
            <Button icon="swap_horiz" disabled={busy || !opted} onClick={() => sync("all")}>
              Sync all
            </Button>
          )}
        </div>
      </header>
      {busy && !editing && <LoadingStatus>{pending}</LoadingStatus>}
      {error && !editing && <Feedback>{error}</Feedback>}
      {notice && <Feedback tone="success">{notice}</Feedback>}
      {results.length > 0 && (
        <Feedback tone={results.some((r) => r.failed) ? "warning" : "success"}>
          {results.map(({ feed, message }) => titles[feed] + " · " + message).join("  /  ")}
        </Feedback>
      )}
      {view && !view.enabled && (
        <Card title="Radar is off" icon="stacks">
          <div className="space-y-4">
            <p className={muted}>
              Enable Radar to browse the bundled catalog. Downloads require a separate opt-in. If
              you opted in before, turning Radar back on can resume syncing.
            </p>
            <div className="flex flex-wrap items-center gap-4">
              <Button disabled={busy} onClick={() => void enable()}>
                Enable Radar
              </Button>
              <Link href="/dashboard/settings/feature-flags">Feature flags</Link>
            </div>
          </div>
        </Card>
      )}
      {active && (
        <>
          <Card>
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="min-w-0 space-y-2">
                <div className="flex flex-wrap items-center gap-2">
                  <SectionTitle>{count(active.models.length)} models</SectionTitle>
                  <Badge>
                    {active.caches.catalog.available ? "Verified catalog" : "Bundled catalog"}
                  </Badge>
                  <Badge variant={opted ? "primary" : "outline"}>
                    {opted ? "Sync on" : "Sync paused"}
                  </Badge>
                </div>
                <p className={muted}>
                  {opted
                    ? "Daily updates with hourly referral checks."
                    : "Start syncing for daily updates and hourly referral checks."}
                  {active.caches.catalog.available &&
                    " Last catalog update " + when(active.caches.catalog.fetchedAt) + "."}
                </p>
              </div>
              <Button disabled={busy} variant="secondary" onClick={() => void toggleSync()}>
                {opted ? "Pause syncing" : "Start syncing"}
              </Button>
            </div>
          </Card>
          <Tabs<Tab>
            label="Radar workspace"
            items={tabs}
            value={tab}
            disabled={busy}
            onValueChange={(next) => {
              setTab(next);
              setContent(null);
              setNotice("");
              setError("");
            }}
          >
            {(tab === "catalog" || tab === "local") && (
              <Models
                key={tab}
                view={active}
                localOnly={tab === "local"}
                busy={busy}
                edit={(item) => {
                  setError("");
                  setEditing(item);
                }}
                restore={(id) => commit(id, { type: "restore" })}
              />
            )}
            {tab === "feeds" && (
              <Feeds view={active} busy={busy} content={content} load={load} sync={sync} />
            )}
            {tab === "settings" && (
              <SettingsPanel view={active} busy={busy} change={changeKey} disable={disable} />
            )}
          </Tabs>
          {editing && (
            <EditModel
              item={editing}
              error={error}
              busy={busy}
              dismiss={() => {
                setEditing(null);
                setError("");
              }}
              commit={(action) => commit(editing.id, action)}
            />
          )}
        </>
      )}
    </div>
  );
}
