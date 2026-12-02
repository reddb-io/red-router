import { useEffect, useMemo, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import { Button, Card } from "./components";

type PriceRecord = Record<string, unknown>;
type Pricing = Record<string, Record<string, PriceRecord>>;
type Sources = Record<string, Record<string, string>>;

const TOKEN_FIELDS = [
  ["input", "Input"],
  ["output", "Output"],
  ["cached", "Cached input"],
  ["cache_creation", "Cache write"],
  ["reasoning", "Reasoning"],
] as const;
type TokenField = (typeof TOKEN_FIELDS)[number][0];
type Draft = { provider: string; model: string } & Record<TokenField, string>;

const EMPTY_DRAFT: Draft = {
  provider: "",
  model: "",
  input: "",
  output: "",
  cached: "",
  cache_creation: "",
  reasoning: "",
};
const MAX_ROWS = 200;
const inputClass =
  "w-full rounded-lg border border-black/10 dark:border-white/10 bg-surface px-3 py-2 text-sm text-text focus:outline-none focus:ring-2 focus:ring-primary/40";

async function request(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => null);
  if (!response.ok) {
    const error = body?.error;
    throw new Error(
      typeof error === "string" ? error : error?.message || `Request failed (${response.status})`
    );
  }
  return body;
}

const object = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

function price(value: unknown): string {
  return typeof value === "number" ? String(value) : "";
}

/** Legacy Costs → Pricing: operator price overrides per provider and model (USD per 1M tokens). */
export default function PricingPage() {
  const [pricing, setPricing] = useState<Pricing>({});
  const [sources, setSources] = useState<Sources>({});
  const [loaded, setLoaded] = useState(false);
  const [filter, setFilter] = useState("");
  const [draft, setDraft] = useState<Draft>(EMPTY_DRAFT);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [reload, setReload] = useState(0);

  useEffect(() => {
    let active = true;
    request("/api/admin/pricing?includeSources=1")
      .then((body) => {
        if (!active) return;
        const value = object(body) ? body : {};
        setPricing(object(value.pricing) ? (value.pricing as Pricing) : {});
        setSources(object(value.sourceMap) ? (value.sourceMap as Sources) : {});
        setLoaded(true);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Could not load pricing.");
      });
    return () => {
      active = false;
    };
  }, [reload]);

  const rows = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    const all: Array<{ provider: string; model: string; record: PriceRecord; source: string }> =
      [];
    for (const [provider, models] of Object.entries(pricing)) {
      for (const [model, record] of Object.entries(models)) {
        if (needle && !`${provider}/${model}`.toLowerCase().includes(needle)) continue;
        all.push({ provider, model, record, source: sources[provider]?.[model] ?? "" });
      }
    }
    all.sort((a, b) => a.provider.localeCompare(b.provider) || a.model.localeCompare(b.model));
    return all;
  }, [pricing, sources, filter]);

  async function run(action: () => Promise<unknown>, message: string) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
      setNotice(message);
      setReload((value) => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed.");
    } finally {
      setBusy(false);
    }
  }

  function edit(provider: string, model: string, record: PriceRecord) {
    setDraft({
      provider,
      model,
      input: price(record.input),
      output: price(record.output),
      cached: price(record.cached),
      cache_creation: price(record.cache_creation),
      reasoning: price(record.reasoning),
    });
  }

  function save() {
    const provider = draft.provider.trim();
    const model = draft.model.trim();
    if (!provider || !model) {
      setError("Provider and model are required.");
      return;
    }
    // The legacy editor sends the whole record back: other fields keep their values.
    const record: PriceRecord = { ...(pricing[provider]?.[model] ?? {}) };
    for (const [field] of TOKEN_FIELDS) {
      const raw = draft[field].trim();
      if (raw === "") {
        delete record[field];
        continue;
      }
      const value = Number(raw);
      if (!Number.isFinite(value) || value < 0) {
        setError(`${field} must be a non-negative number.`);
        return;
      }
      record[field] = value;
    }
    void run(
      () =>
        request("/api/admin/pricing", {
          method: "PATCH",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ [provider]: { [model]: record } }),
        }),
      `Saved pricing for ${provider}/${model}.`
    );
  }

  function reset(provider?: string, model?: string) {
    const query = new URLSearchParams();
    if (provider) query.set("provider", provider);
    if (model) query.set("model", model);
    const suffix = query.toString() ? `?${query}` : "";
    if (!provider && !window.confirm("Reset every pricing override?")) return;
    void run(
      () => request(`/api/admin/pricing${suffix}`, { method: "DELETE" }),
      provider ? `Reset pricing for ${provider}${model ? `/${model}` : ""}.` : "Reset all overrides."
    );
  }

  return (
    <div className="space-y-4">
      <Card
        title="Pricing"
        subtitle="Prices in USD per 1M tokens. Overrides win over the synchronized prices in usage accounting; models without a price here use the models.dev catalog price."
        action={
          <Button variant="outline" icon="restart_alt" disabled={busy} onClick={() => reset()}>
            Reset all overrides
          </Button>
        }
      >
        {error && (
          <p role="alert" className="mb-3 text-error">
            {error}
          </p>
        )}
        {notice && (
          <p role="status" className="mb-3">
            {notice}
          </p>
        )}
        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-7">
          <label className="flex flex-col gap-1 text-xs font-medium text-text-muted">
            Provider
            <input
              className={inputClass}
              value={draft.provider}
              onChange={(e) => setDraft({ ...draft, provider: e.target.value })}
              placeholder="openai"
            />
          </label>
          <label className="flex flex-col gap-1 text-xs font-medium text-text-muted">
            Model
            <input
              className={inputClass}
              value={draft.model}
              onChange={(e) => setDraft({ ...draft, model: e.target.value })}
              placeholder="gpt-4o"
            />
          </label>
          {TOKEN_FIELDS.map(([field, label]) => (
            <label key={field} className="flex flex-col gap-1 text-xs font-medium text-text-muted">
              {label}
              <input
                className={inputClass}
                inputMode="decimal"
                value={draft[field]}
                onChange={(e) => setDraft({ ...draft, [field]: e.target.value })}
              />
            </label>
          ))}
        </div>
        <div className="mt-3 flex gap-2">
          <Button icon="save" loading={busy} onClick={save}>
            Save override
          </Button>
          <Button variant="ghost" disabled={busy} onClick={() => setDraft(EMPTY_DRAFT)}>
            Clear
          </Button>
        </div>
      </Card>
      <Card
        title="Prices"
        action={
          <input
            className={`${inputClass} max-w-xs`}
            aria-label="Filter prices"
            placeholder="Filter provider or model"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
        }
      >
        {!loaded ? (
          <p className="text-text-muted">Loading pricing…</p>
        ) : rows.length === 0 ? (
          <p className="text-text-muted">No prices stored yet.</p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-sm">
              <thead>
                <tr className="text-left text-text-muted">
                  <th className="py-2 pr-3">Provider / model</th>
                  {TOKEN_FIELDS.map(([field, label]) => (
                    <th key={field} className="py-2 pr-3">
                      {label}
                    </th>
                  ))}
                  <th className="py-2 pr-3">Source</th>
                  <th className="py-2" />
                </tr>
              </thead>
              <tbody>
                {rows.slice(0, MAX_ROWS).map(({ provider, model, record, source }) => (
                  <tr key={`${provider}/${model}`} className="border-t border-border">
                    <td className="py-2 pr-3 font-mono text-xs">
                      {provider}/{model}
                    </td>
                    {TOKEN_FIELDS.map(([field]) => (
                      <td key={field} className="py-2 pr-3">
                        {price(record[field]) || "—"}
                      </td>
                    ))}
                    <td className="py-2 pr-3">{source === "user" ? "override" : source}</td>
                    <td className="flex gap-1 py-2">
                      <Button variant="ghost" icon="edit" onClick={() => edit(provider, model, record)}>
                        Edit
                      </Button>
                      {source === "user" && (
                        <Button
                          variant="ghost"
                          icon="restart_alt"
                          disabled={busy}
                          onClick={() => reset(provider, model)}
                        >
                          Reset
                        </Button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {rows.length > MAX_ROWS && (
              <p className="mt-2 text-text-muted">
                Showing {MAX_ROWS} of {rows.length} prices; filter to narrow the list.
              </p>
            )}
          </div>
        )}
      </Card>
    </div>
  );
}
