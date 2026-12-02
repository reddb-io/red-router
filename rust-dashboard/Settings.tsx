import { useEffect, useState, type ReactNode } from "react";
import { rustAdminFetch } from "./api/browserClient";
import { Button, Card } from "./components";

type GlobalSettings = Record<string, unknown>;
type SaveSetting = (key: string, value: unknown) => Promise<unknown>;

export type SettingsSectionId = "prompts" | "cache" | "requests" | "ai" | "routing";

const sections: readonly { id: SettingsSectionId; label: string; description: string }[] = [
  { id: "prompts", label: "Prompts", description: "System prompt added to chat requests" },
  { id: "cache", label: "Cache", description: "Response cache and prompt cache markers" },
  { id: "requests", label: "Requests", description: "Body limit, replay window and model names" },
  { id: "ai", label: "AI", description: "Responses state and provider fast tiers" },
  { id: "routing", label: "Routing", description: "Account selection and combo behaviour" },
];

const inputClass =
  "w-full rounded border border-border bg-surface px-3 py-2 text-text-main disabled:opacity-60";

/** The settings section a legacy settings URL opens. */
export function settingsSectionFromPath(path: string): SettingsSectionId {
  const segment = path.split(/[?#]/, 1)[0]?.replace(/\/+$/, "").split("/").pop() ?? "";
  switch (segment) {
    case "cache":
      return "cache";
    case "advanced":
    case "requests":
      return "requests";
    case "ai":
      return "ai";
    case "routing":
      return "routing";
    default:
      return "prompts";
  }
}

/** A newline- or comma-separated model list, trimmed and without duplicates. */
export function parseModelList(text: string): string[] {
  return [
    ...new Set(
      text
        .split(/[\n,]/)
        .map((model) => model.trim())
        .filter(Boolean)
    ),
  ];
}

async function adminRequest(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustAdminFetch(path, init);
  const body: unknown = await response.json().catch(() => ({}));
  if (!response.ok) {
    const error = body && typeof body === "object" ? (body as { error?: unknown }).error : null;
    const message =
      typeof error === "string"
        ? error
        : error && typeof error === "object" && typeof (error as { message?: unknown }).message === "string"
          ? (error as { message: string }).message
          : `Request failed (${response.status})`;
    throw new Error(message);
  }
  return body;
}

function messageOf(cause: unknown, fallback: string): string {
  return cause instanceof Error ? cause.message : fallback;
}

function objectSetting(settings: GlobalSettings, key: string): Record<string, unknown> {
  const value = settings[key];
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function stringSetting(settings: GlobalSettings, key: string, fallback: string): string {
  const value = settings[key];
  return typeof value === "string" ? value : fallback;
}

function numberText(value: unknown): string {
  return typeof value === "number" ? String(value) : "";
}

function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

/** Save one or more settings from a section and report the outcome. */
function useSectionSave(save: SaveSetting) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  async function run(entries: [string, unknown][], done: string) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      for (const [key, value] of entries) await save(key, value);
      setNotice(done);
    } catch (cause) {
      setError(messageOf(cause, "Could not save the setting."));
    } finally {
      setBusy(false);
    }
  }
  return { busy, error, notice, run };
}

function Feedback({ error, notice }: { error: string; notice: string }) {
  return (
    <>
      {error && (
        <p role="alert" className="mt-3 text-sm text-error">
          {error}
        </p>
      )}
      {notice && <p className="mt-3 text-sm text-success">{notice}</p>}
    </>
  );
}

function Toggle({
  label,
  checked,
  disabled,
  onChange,
  hint,
}: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
  hint?: ReactNode;
}) {
  return (
    <div>
      <label className="flex items-center gap-2 text-sm font-medium">
        <input
          type="checkbox"
          checked={checked}
          disabled={disabled}
          onChange={(event) => onChange(event.target.checked)}
        />
        {label}
      </label>
      {hint && <p className="ms-6 mt-1 text-xs text-text-muted">{hint}</p>}
    </div>
  );
}

function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <label className="block text-sm font-medium">
      {label}
      <div className="mt-1 font-normal">{children}</div>
      {hint && <span className="mt-1 block text-xs font-normal text-text-muted">{hint}</span>}
    </label>
  );
}

function PromptsSection({ settings, save }: { settings: GlobalSettings; save: SaveSetting }) {
  const stored = objectSetting(settings, "custom_system_prompt");
  const [enabled, setEnabled] = useState(stored.enabled === true);
  const [prompt, setPrompt] = useState(typeof stored.prompt === "string" ? stored.prompt : "");
  const { busy, error, notice, run } = useSectionSave(save);
  return (
    <Card
      title="Global system prompt"
      subtitle="Added to every chat-like request before it reaches a provider, as the legacy custom system prompt."
    >
      <div className="space-y-4">
        <Toggle label="Inject the system prompt" checked={enabled} disabled={busy} onChange={setEnabled} />
        <Field
          label="System prompt"
          hint={`${prompt.length.toLocaleString()} of 100,000 characters. A request's own system message is kept after this one.`}
        >
          <textarea
            className={inputClass}
            rows={8}
            maxLength={100_000}
            disabled={busy}
            value={prompt}
            onChange={(event) => setPrompt(event.target.value)}
          />
        </Field>
        <Button
          disabled={busy || (enabled && !prompt.trim())}
          onClick={() => void run([["custom_system_prompt", { enabled, prompt }]], "System prompt saved.")}
        >
          Save prompt
        </Button>
      </div>
      <Feedback error={error} notice={notice} />
    </Card>
  );
}

interface CacheStats {
  memoryEntries?: number;
  dbEntries?: number;
  hits?: number;
  misses?: number;
  hitRate?: string;
  tokensSaved?: number;
}

interface CacheEntry {
  signature: string;
  model: string;
  hit_count: number;
  tokens_saved: number;
  created_at: string;
  expires_at: string;
}

interface CacheEntriesPage {
  entries: CacheEntry[];
  total: number;
  totalPages: number;
}

function readCacheEntries(value: unknown): CacheEntriesPage {
  const body = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  const entries = Array.isArray(body.entries) ? (body.entries as CacheEntry[]) : [];
  const pagination =
    body.pagination && typeof body.pagination === "object"
      ? (body.pagination as Record<string, unknown>)
      : {};
  return {
    entries,
    total: typeof pagination.total === "number" ? pagination.total : entries.length,
    totalPages: typeof pagination.totalPages === "number" ? pagination.totalPages : 1,
  };
}

function CacheSection({ settings, save }: { settings: GlobalSettings; save: SaveSetting }) {
  const [enabled, setEnabled] = useState(objectSetting(settings, "response_cache").enabled === true);
  const [mode, setMode] = useState(stringSetting(settings, "cache_control_mode", "auto"));
  const { busy, error, notice, run } = useSectionSave(save);
  const [stats, setStats] = useState<CacheStats | null>(null);
  const [page, setPage] = useState(1);
  const [search, setSearch] = useState("");
  const [query, setQuery] = useState("");
  const [entries, setEntries] = useState<CacheEntriesPage | null>(null);
  const [revision, setRevision] = useState(0);
  const [cacheBusy, setCacheBusy] = useState(false);
  const [cacheError, setCacheError] = useState("");
  const [cacheNotice, setCacheNotice] = useState("");

  useEffect(() => {
    let active = true;
    const params = new URLSearchParams({ page: String(page), limit: "20" });
    if (query) params.set("search", query);
    Promise.all([
      adminRequest("/api/admin/cache"),
      adminRequest(`/api/admin/cache/entries?${params.toString()}`),
    ])
      .then(([statsBody, entriesBody]) => {
        if (!active) return;
        const value = statsBody && typeof statsBody === "object" ? (statsBody as Record<string, unknown>) : {};
        setStats((value.semanticCache as CacheStats | undefined) ?? {});
        setEntries(readCacheEntries(entriesBody));
      })
      .catch((cause) => {
        if (active) setCacheError(messageOf(cause, "Could not load the response cache."));
      });
    return () => {
      active = false;
    };
  }, [page, query, revision]);

  async function invalidate(path: string, done: string) {
    setCacheBusy(true);
    setCacheError("");
    setCacheNotice("");
    try {
      await adminRequest(path, { method: "DELETE" });
      setCacheNotice(done);
      setRevision((value) => value + 1);
    } catch (cause) {
      setCacheError(messageOf(cause, "Could not change the response cache."));
    } finally {
      setCacheBusy(false);
    }
  }

  const statItems: [string, string][] = stats
    ? [
        ["Stored answers", String(stats.dbEntries ?? 0)],
        ["In memory", String(stats.memoryEntries ?? 0)],
        ["Hits", String(stats.hits ?? 0)],
        ["Misses", String(stats.misses ?? 0)],
        ["Hit rate", `${stats.hitRate ?? "0.0"}%`],
        ["Tokens saved", (stats.tokensSaved ?? 0).toLocaleString()],
      ]
    : [];

  return (
    <div className="space-y-6">
      <Card
        title="Cache behaviour"
        subtitle="The response cache answers an identical non-streaming request from a stored answer instead of calling the provider."
      >
        <div className="space-y-4">
          <Toggle
            label="Enable the response cache"
            checked={enabled}
            disabled={busy}
            onChange={setEnabled}
            hint="Off by default. A client key can still opt out of the cache."
          />
          <Field
            label="Client prompt cache markers"
            hint="Auto keeps cache_control markers only for Claude Code clients; Always keeps every client's markers; Never strips them."
          >
            <select className={inputClass} value={mode} disabled={busy} onChange={(event) => setMode(event.target.value)}>
              <option value="auto">Auto</option>
              <option value="always">Always preserve</option>
              <option value="never">Never preserve</option>
            </select>
          </Field>
          <Button
            disabled={busy}
            onClick={() =>
              void run(
                [
                  ["response_cache", { enabled }],
                  ["cache_control_mode", mode],
                ],
                "Cache settings saved."
              )
            }
          >
            Save cache settings
          </Button>
        </div>
        <Feedback error={error} notice={notice} />
      </Card>
      <Card
        title="Stored answers"
        subtitle="Entries never show the stored answer itself."
        action={
          <Button
            variant="danger"
            disabled={cacheBusy}
            onClick={() => void invalidate("/api/admin/cache", "Response cache cleared and counters reset.")}
          >
            Clear cache
          </Button>
        }
      >
        {statItems.length > 0 && (
          <dl className="mb-4 grid grid-cols-2 gap-3 md:grid-cols-6">
            {statItems.map(([label, value]) => (
              <div key={label} className="rounded border border-border p-3">
                <dt className="text-xs text-text-muted">{label}</dt>
                <dd className="mt-1 text-lg font-semibold">{value}</dd>
              </div>
            ))}
          </dl>
        )}
        <form
          className="mb-3 flex flex-wrap gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            setPage(1);
            setQuery(search.trim());
          }}
        >
          <input
            className={`${inputClass} max-w-sm`}
            aria-label="Search cached answers"
            placeholder="Signature or model"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
          <Button type="submit" variant="outline">
            Search
          </Button>
        </form>
        {entries && entries.entries.length === 0 && (
          <p className="text-sm text-text-muted">No stored answers{query ? " match this search" : ""}.</p>
        )}
        {entries && entries.entries.length > 0 && (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-sm">
              <thead className="text-xs text-text-muted">
                <tr>
                  <th className="py-2 pe-3">Model</th>
                  <th className="py-2 pe-3">Signature</th>
                  <th className="py-2 pe-3">Hits</th>
                  <th className="py-2 pe-3">Tokens saved</th>
                  <th className="py-2 pe-3">Expires</th>
                  <th className="py-2" />
                </tr>
              </thead>
              <tbody>
                {entries.entries.map((entry) => (
                  <tr key={entry.signature} className="border-t border-border">
                    <td className="py-2 pe-3">{entry.model}</td>
                    <td className="max-w-[16rem] truncate py-2 pe-3 font-mono text-xs" title={entry.signature}>
                      {entry.signature}
                    </td>
                    <td className="py-2 pe-3">{entry.hit_count}</td>
                    <td className="py-2 pe-3">{entry.tokens_saved.toLocaleString()}</td>
                    <td className="py-2 pe-3">{new Date(entry.expires_at).toLocaleString()}</td>
                    <td className="py-2 text-end">
                      <Button
                        variant="ghost"
                        disabled={cacheBusy}
                        aria-label={`Remove the cached answer for ${entry.model}`}
                        onClick={() =>
                          void invalidate(
                            `/api/admin/cache/entries?signature=${encodeURIComponent(entry.signature)}`,
                            "Cached answer removed."
                          )
                        }
                      >
                        Remove
                      </Button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {entries && entries.totalPages > 1 && (
          <div className="mt-3 flex items-center gap-2 text-sm">
            <Button variant="outline" disabled={page <= 1} onClick={() => setPage(page - 1)}>
              Previous
            </Button>
            <span>
              Page {page} of {entries.totalPages} ({entries.total} answers)
            </span>
            <Button variant="outline" disabled={page >= entries.totalPages} onClick={() => setPage(page + 1)}>
              Next
            </Button>
          </div>
        )}
        <Feedback error={cacheError} notice={cacheNotice} />
      </Card>
    </div>
  );
}

function RequestsSection({ settings, save }: { settings: GlobalSettings; save: SaveSetting }) {
  const [bodyMb, setBodyMb] = useState(numberText(settings.max_body_size_mb));
  const [windowMs, setWindowMs] = useState(numberText(settings.idempotency_window_ms));
  const [stripPrefix, setStripPrefix] = useState(settings.strip_model_prefix === true);
  const [skipContext, setSkipContext] = useState(settings.context_window_checks_disabled === true);
  const { busy, error, notice, run } = useSectionSave(save);
  const body = Number(bodyMb);
  const replayMs = Number(windowMs);
  const bodyValid = !bodyMb || (Number.isInteger(body) && body >= 1 && body <= 500);
  const windowValid = !windowMs || (Number.isInteger(replayMs) && replayMs >= 1);
  function submit() {
    const entries: [string, unknown][] = [["strip_model_prefix", stripPrefix]];
    // Unset, the DISABLE_CONTEXT_WINDOW_CHECKS environment variable decides.
    if (skipContext || typeof settings.context_window_checks_disabled === "boolean") {
      entries.push(["context_window_checks_disabled", skipContext]);
    }
    if (bodyMb) entries.push(["max_body_size_mb", body]);
    if (windowMs) entries.push(["idempotency_window_ms", replayMs]);
    void run(entries, "Request settings saved.");
  }
  return (
    <Card title="Request handling" subtitle="Limits and normalisation applied to every client request.">
      <div className="grid gap-4 md:grid-cols-2">
        <Field
          label="Request body limit (MiB)"
          hint="1 to 500. Blank keeps the server's configured limit (10 MiB unless overridden)."
        >
          <input
            className={inputClass}
            inputMode="numeric"
            disabled={busy}
            value={bodyMb}
            aria-invalid={!bodyValid}
            onChange={(event) => setBodyMb(event.target.value)}
          />
        </Field>
        <Field
          label="Replay window (ms)"
          hint="An identical chat request inside this window gets the first answer again. Blank keeps 5000 ms."
        >
          <input
            className={inputClass}
            inputMode="numeric"
            disabled={busy}
            value={windowMs}
            aria-invalid={!windowValid}
            onChange={(event) => setWindowMs(event.target.value)}
          />
        </Field>
      </div>
      <div className="mt-4 space-y-3">
        <Toggle
          label="Strip the provider prefix from model names"
          checked={stripPrefix}
          disabled={busy}
          onChange={setStripPrefix}
          hint="A provider/model request then resolves the bare model name across every provider."
        />
        <Toggle
          label="Skip local context window checks"
          checked={skipContext}
          disabled={busy}
          onChange={setSkipContext}
          hint="The provider decides whether a long prompt fits; the model's output cap still applies."
        />
      </div>
      <Button className="mt-4" disabled={busy || !bodyValid || !windowValid} onClick={submit}>
        Save request settings
      </Button>
      <Feedback error={error} notice={notice} />
    </Card>
  );
}

function AiSection({ settings, save }: { settings: GlobalSettings; save: SaveSetting }) {
  const codex = objectSetting(settings, "codex_service_tier");
  const claude = objectSetting(settings, "claude_fast_mode");
  const [responsesMode, setResponsesMode] = useState(
    stringSetting(settings, "responses_previous_response_id_mode", "auto")
  );
  const [codexEnabled, setCodexEnabled] = useState(codex.enabled === true);
  const [codexTier, setCodexTier] = useState(typeof codex.tier === "string" ? codex.tier : "priority");
  const [codexModels, setCodexModels] = useState(stringList(codex.supported_models).join("\n"));
  const [claudeEnabled, setClaudeEnabled] = useState(claude.enabled === true);
  const [claudeModels, setClaudeModels] = useState(stringList(claude.supported_models).join("\n"));
  const [classifier, setClassifier] = useState(stringSetting(settings, "claude_classifier_compat", "off"));
  const [signatures, setSignatures] = useState(
    stringSetting(settings, "antigravity_signature_cache_mode", "enabled")
  );
  const { busy, error, notice, run } = useSectionSave(save);
  function submit() {
    void run(
      [
        ["responses_previous_response_id_mode", responsesMode],
        [
          "codex_service_tier",
          {
            ...codex,
            enabled: codexEnabled,
            tier: codexTier,
            supported_models: parseModelList(codexModels),
          },
        ],
        ["claude_fast_mode", { enabled: claudeEnabled, supported_models: parseModelList(claudeModels) }],
        ["claude_classifier_compat", classifier],
        ["antigravity_signature_cache_mode", signatures],
      ],
      "AI settings saved."
    );
  }
  return (
    <Card title="Model behaviour" subtitle="Protocol state and provider-specific fast tiers.">
      <div className="space-y-5">
        <Field
          label="Responses previous_response_id"
          hint="Auto strips it for translated traffic unless the input would be empty; Strip always removes it; Preserve forwards it. Outside Preserve a request naming a previous response gets previous_response_not_found so the client resends its history."
        >
          <select
            className={inputClass}
            value={responsesMode}
            disabled={busy}
            onChange={(event) => setResponsesMode(event.target.value)}
          >
            <option value="auto">Auto</option>
            <option value="strip">Strip</option>
            <option value="preserve">Preserve</option>
          </select>
        </Field>
        <fieldset className="space-y-3 rounded border border-border p-3">
          <legend className="px-1 text-sm font-semibold">Codex service tier</legend>
          <Toggle label="Request a service tier for Codex models" checked={codexEnabled} disabled={busy} onChange={setCodexEnabled} />
          <Field label="Tier">
            <select className={inputClass} value={codexTier} disabled={busy} onChange={(event) => setCodexTier(event.target.value)}>
              <option value="priority">Priority (Fast)</option>
              <option value="flex">Flex</option>
              <option value="default">Default</option>
            </select>
          </Field>
          <Field label="Eligible models" hint="One per line. Blank uses the default Fast-eligible models.">
            <textarea className={inputClass} rows={3} disabled={busy} value={codexModels} onChange={(event) => setCodexModels(event.target.value)} />
          </Field>
        </fieldset>
        <fieldset className="space-y-3 rounded border border-border p-3">
          <legend className="px-1 text-sm font-semibold">Claude Fast Mode</legend>
          <Toggle
            label="Ask a paired CLIProxyAPI for Anthropic Fast Mode"
            checked={claudeEnabled}
            disabled={busy}
            onChange={setClaudeEnabled}
          />
          <Field label="Supported models" hint="One per line; dated variants match. Blank uses the default Claude models.">
            <textarea className={inputClass} rows={3} disabled={busy} value={claudeModels} onChange={(event) => setClaudeModels(event.target.value)} />
          </Field>
        </fieldset>
        <div className="grid gap-4 md:grid-cols-2">
          <Field label="Claude classifier compatibility" hint="Adjusts Claude Code classifier requests: off, only when detected, or always.">
            <select className={inputClass} value={classifier} disabled={busy} onChange={(event) => setClassifier(event.target.value)}>
              <option value="off">Off</option>
              <option value="auto">Auto</option>
              <option value="always">Always</option>
            </select>
          </Field>
          <Field label="Antigravity thought signatures" hint="Whether cached thought signatures are replayed to Antigravity.">
            <select className={inputClass} value={signatures} disabled={busy} onChange={(event) => setSignatures(event.target.value)}>
              <option value="enabled">Use the signature cache</option>
              <option value="bypass">Bypass</option>
              <option value="bypass-strict">Bypass (strict)</option>
            </select>
          </Field>
        </div>
        <Button disabled={busy} onClick={submit}>
          Save AI settings
        </Button>
      </div>
      <Feedback error={error} notice={notice} />
    </Card>
  );
}

export const accountStrategies: readonly { value: string; label: string }[] = [
  { value: "fill-first", label: "Fill first (priority order)" },
  { value: "cost-optimized", label: "Cost optimised" },
  { value: "round-robin", label: "Round robin (sticky)" },
  { value: "least-used", label: "Least recently used" },
  { value: "random", label: "Random" },
  { value: "strict-random", label: "Shuffled deck" },
  { value: "p2c", label: "Power of two choices" },
  { value: "health", label: "Healthiest first" },
  { value: "expiry-first", label: "Expiring quota first" },
];

interface StrategyRow {
  provider: string;
  strategy: string;
  limit: string;
}

/** The provider_strategies value for a default choice and per-provider rows. */
export function strategiesValue(defaultStrategy: string, defaultLimit: string, rows: StrategyRow[]) {
  const choice = (strategy: string, limit: string) => ({
    ...(strategy ? { strategy } : {}),
    ...(limit ? { sticky_round_robin_limit: Number(limit) } : {}),
  });
  const providers: Record<string, ReturnType<typeof choice>> = {};
  for (const row of rows) {
    const provider = row.provider.trim();
    if (provider) providers[provider] = choice(row.strategy, row.limit);
  }
  return { default: choice(defaultStrategy, defaultLimit), providers };
}

function RoutingSection({ settings, save }: { settings: GlobalSettings; save: SaveSetting }) {
  const stored = objectSetting(settings, "provider_strategies");
  const storedDefault =
    stored.default && typeof stored.default === "object" ? (stored.default as Record<string, unknown>) : {};
  const storedProviders =
    stored.providers && typeof stored.providers === "object"
      ? (stored.providers as Record<string, Record<string, unknown>>)
      : {};
  const [strategy, setStrategy] = useState(typeof storedDefault.strategy === "string" ? storedDefault.strategy : "");
  const [limit, setLimit] = useState(numberText(storedDefault.sticky_round_robin_limit));
  const [rows, setRows] = useState<StrategyRow[]>(() =>
    Object.entries(storedProviders).map(([provider, choice]) => ({
      provider,
      strategy: typeof choice?.strategy === "string" ? choice.strategy : "",
      limit: numberText(choice?.sticky_round_robin_limit),
    }))
  );
  const [comboLimit, setComboLimit] = useState(numberText(settings.combo_sticky_round_robin_limit));
  const [autoPromote, setAutoPromote] = useState(settings.combo_auto_promote === true);
  const [affinity, setAffinity] = useState(settings.prompt_cache_affinity !== false);
  const [stickiness, setStickiness] = useState(settings.session_stickiness !== false);
  const [expansion, setExpansion] = useState(settings.combo_connection_aware_expansion === true);
  const { busy, error, notice, run } = useSectionSave(save);
  const limitValid = (value: string) =>
    !value || (Number.isInteger(Number(value)) && Number(value) >= 0 && Number(value) <= 10_000);
  const comboValid =
    !comboLimit || (Number.isInteger(Number(comboLimit)) && Number(comboLimit) >= 1 && Number(comboLimit) <= 1_000);
  const valid = limitValid(limit) && rows.every((row) => limitValid(row.limit)) && comboValid;
  function updateRow(index: number, patch: Partial<StrategyRow>) {
    setRows((current) => current.map((row, at) => (at === index ? { ...row, ...patch } : row)));
  }
  function submit() {
    const entries: [string, unknown][] = [
      ["provider_strategies", strategiesValue(strategy, limit, rows)],
      ["combo_auto_promote", autoPromote],
      ["prompt_cache_affinity", affinity],
      ["session_stickiness", stickiness],
      ["combo_connection_aware_expansion", expansion],
    ];
    if (comboLimit) entries.push(["combo_sticky_round_robin_limit", Number(comboLimit)]);
    void run(entries, "Routing settings saved.");
  }
  return (
    <div className="space-y-6">
      <Card
        title="Account selection"
        subtitle="How a provider with several accounts picks the one that serves a request."
      >
        <div className="grid gap-4 md:grid-cols-2">
          <Field label="Default strategy">
            <select className={inputClass} value={strategy} disabled={busy} onChange={(event) => setStrategy(event.target.value)}>
              <option value="">Fill first (default)</option>
              {accountStrategies.map((item) => (
                <option key={item.value} value={item.value}>
                  {item.label}
                </option>
              ))}
            </select>
          </Field>
          <Field label="Sticky round-robin limit" hint="Requests sent to one account before rotating. Blank keeps 3.">
            <input
              className={inputClass}
              inputMode="numeric"
              disabled={busy}
              value={limit}
              aria-invalid={!limitValid(limit)}
              onChange={(event) => setLimit(event.target.value)}
            />
          </Field>
        </div>
        <h4 className="mt-5 text-sm font-semibold">Provider overrides</h4>
        {rows.length === 0 && <p className="mt-1 text-sm text-text-muted">Every provider uses the default.</p>}
        <ul className="mt-2 space-y-2">
          {rows.map((row, index) => (
            <li key={index} className="grid gap-2 md:grid-cols-[1fr_1fr_8rem_auto]">
              <input
                className={inputClass}
                aria-label="Provider id"
                placeholder="Provider id"
                disabled={busy}
                value={row.provider}
                onChange={(event) => updateRow(index, { provider: event.target.value })}
              />
              <select
                className={inputClass}
                aria-label="Provider strategy"
                disabled={busy}
                value={row.strategy}
                onChange={(event) => updateRow(index, { strategy: event.target.value })}
              >
                <option value="">Inherit</option>
                {accountStrategies.map((item) => (
                  <option key={item.value} value={item.value}>
                    {item.label}
                  </option>
                ))}
              </select>
              <input
                className={inputClass}
                aria-label="Provider sticky limit"
                placeholder="Inherit"
                inputMode="numeric"
                disabled={busy}
                value={row.limit}
                aria-invalid={!limitValid(row.limit)}
                onChange={(event) => updateRow(index, { limit: event.target.value })}
              />
              <Button
                variant="ghost"
                disabled={busy}
                onClick={() => setRows((current) => current.filter((_, at) => at !== index))}
              >
                Remove
              </Button>
            </li>
          ))}
        </ul>
        <Button
          className="mt-2"
          variant="outline"
          disabled={busy}
          onClick={() => setRows((current) => [...current, { provider: "", strategy: "", limit: "" }])}
        >
          Add provider override
        </Button>
      </Card>
      <Card title="Combo defaults" subtitle="Applied to every combo that does not set its own value.">
        <div className="space-y-3">
          <Field label="Combo round-robin batch" hint="1 to 1000 requests per target before a round-robin combo rotates. Blank uses the account sticky limit.">
            <input
              className={`${inputClass} max-w-xs`}
              inputMode="numeric"
              disabled={busy}
              value={comboLimit}
              aria-invalid={!comboValid}
              onChange={(event) => setComboLimit(event.target.value)}
            />
          </Field>
          <Toggle
            label="Prompt cache affinity"
            checked={affinity}
            disabled={busy}
            onChange={setAffinity}
            hint="Prefer the target that is likely to hold the conversation's prompt cache."
          />
          <Toggle
            label="Session stickiness"
            checked={stickiness}
            disabled={busy}
            onChange={setStickiness}
            hint="Send a conversation back to the connection that served it."
          />
          <Toggle
            label="Promote successful targets"
            checked={autoPromote}
            disabled={busy}
            onChange={setAutoPromote}
            hint="Move a combo's successful fallback target to the front of the stored combo."
          />
          <Toggle
            label="Connection-aware expansion"
            checked={expansion}
            disabled={busy}
            onChange={setExpansion}
            hint="Expand provider-pool targets per account for balancing strategies."
          />
        </div>
        <p className="mt-4 text-sm text-text-muted">
          Quota preflight, cooldowns and circuit breakers live on the{" "}
          <a className="text-primary hover:underline" href="/dashboard/provider-resilience">
            Resilience
          </a>{" "}
          page.
        </p>
      </Card>
      <div>
        <Button disabled={busy || !valid} onClick={submit}>
          Save routing settings
        </Button>
        <Feedback error={error} notice={notice} />
      </div>
    </div>
  );
}

export default function Settings() {
  const [section, setSection] = useState<SettingsSectionId>(() =>
    settingsSectionFromPath(typeof window === "undefined" ? "" : window.location.pathname)
  );
  const [settings, setSettings] = useState<GlobalSettings | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    adminRequest("/api/admin/global-settings")
      .then((body) => {
        if (!active) return;
        const value = body && typeof body === "object" ? (body as { global_settings?: unknown }).global_settings : null;
        setSettings(value && typeof value === "object" ? (value as GlobalSettings) : {});
      })
      .catch((cause) => {
        if (active) setError(messageOf(cause, "Could not load settings."));
      });
    return () => {
      active = false;
    };
  }, []);

  const save: SaveSetting = async (key, value) => {
    const body = await adminRequest(`/api/admin/global-settings/${encodeURIComponent(key)}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(value),
    });
    const stored = body && typeof body === "object" && "value" in body ? (body as { value: unknown }).value : value;
    setSettings((current) => ({ ...(current ?? {}), [key]: stored }));
    return stored;
  };

  function choose(id: SettingsSectionId) {
    setSection(id);
    const path = `/dashboard/settings/${id === "requests" ? "advanced" : id}`;
    if (typeof window !== "undefined" && window.location.pathname !== path) {
      window.history.replaceState(null, "", path);
    }
  }

  return (
    <section className="space-y-6 p-6">
      <div>
        <h1 className="text-2xl font-semibold">Settings</h1>
        <p className="mt-1 text-sm text-text-muted">Gateway-wide behaviour stored by the daemon and applied to every request.</p>
      </div>
      <div role="tablist" aria-label="Settings sections" className="flex flex-wrap gap-2">
        {sections.map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={section === item.id}
            title={item.description}
            onClick={() => choose(item.id)}
            className={`rounded-lg border px-3 py-2 text-sm font-medium transition-colors ${
              section === item.id
                ? "border-primary bg-primary/10 text-foreground"
                : "border-border text-ink-muted hover:bg-foreground/8 hover:text-foreground"
            }`}
          >
            {item.label}
          </button>
        ))}
      </div>
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
      {!settings && !error && <p className="text-sm text-text-muted">Loading settings…</p>}
      {settings && (
        <div role="tabpanel" aria-label={sections.find((item) => item.id === section)?.label}>
          {section === "prompts" && <PromptsSection settings={settings} save={save} />}
          {section === "cache" && <CacheSection settings={settings} save={save} />}
          {section === "requests" && <RequestsSection settings={settings} save={save} />}
          {section === "ai" && <AiSection settings={settings} save={save} />}
          {section === "routing" && <RoutingSection settings={settings} save={save} />}
        </div>
      )}
    </section>
  );
}
