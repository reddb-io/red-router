import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useState } from "react";
import {
  createRustQuotaGroup,
  createRustQuotaPool,
  deleteRustQuotaGroup,
  deleteRustQuotaPlan,
  deleteRustQuotaPool,
  listRustClientKeys,
  listRustProviders,
  listRustQuotaGroups,
  listRustQuotaKeyModels,
  listRustQuotaKeyScopes,
  listRustQuotaPools,
  listRustQuotaSchedules,
  readRustQuotaPlan,
  readRustQuotaPoolUsage,
  renameRustQuotaGroup,
  replaceRustQuotaPlan,
  replaceRustQuotaSchedules,
  updateRustQuotaPool,
  type RustClientKey,
  type RustProvider,
  type RustQuotaAllocation,
  type RustQuotaDimension,
  type RustQuotaGroup,
  type RustQuotaPlan,
  type RustQuotaPolicy,
  type RustQuotaPool,
  type RustQuotaPoolUsage,
  type RustQuotaUnit,
  type RustQuotaWindow,
} from "./api/browserClient";
import {
  Button,
  DataTable,
  Feedback,
  FieldGroup,
  FieldLabel,
  FieldLegend,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  SelectField,
  Surface,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextArea,
  TextInput,
} from "./components";
const units: RustQuotaUnit[] = ["requests", "tokens", "usd", "percent"];
const windows: RustQuotaWindow[] = ["hourly", "5h", "daily", "weekly", "monthly"];
const policies: RustQuotaPolicy[] = ["hard", "soft", "burst"];

type AllocationDraft = { weight: string; policy: RustQuotaPolicy; cap: string; capUnit: RustQuotaUnit };

type Draft = {
  id: string | null;
  name: string;
  groupId: string;
  connectionIds: string[];
  allocations: Record<string, AllocationDraft>;
  exclusive: boolean;
};

const emptyDraft: Draft = {
  id: null,
  name: "",
  groupId: "group-demo",
  connectionIds: [],
  allocations: {},
  exclusive: false,
};

function allocations(draft: Draft): RustQuotaAllocation[] {
  return Object.entries(draft.allocations).map(([apiKeyId, entry]) => {
    const weight = Number(entry.weight);
    if (!Number.isFinite(weight) || weight < 0 || weight > 100) {
      throw new Error("Each weight must be between 0 and 100.");
    }
    const allocation: RustQuotaAllocation = { apiKeyId, weight, policy: entry.policy };
    if (entry.cap.trim() !== "") {
      const cap = Number(entry.cap);
      if (!Number.isFinite(cap) || cap <= 0) throw new Error("A cap must be positive.");
      allocation.capValue = cap;
      allocation.capUnit = entry.capUnit;
    }
    return allocation;
  });
}

function fromPool(pool: RustQuotaPool, exclusive: boolean): Draft {
  return {
    exclusive,
    id: pool.id,
    name: pool.name,
    groupId: pool.groupId,
    connectionIds: pool.connectionIds,
    allocations: Object.fromEntries(
      pool.allocations.map((allocation) => [
        allocation.apiKeyId,
        {
          weight: String(allocation.weight),
          policy: allocation.policy,
          cap: allocation.capValue === undefined ? "" : String(allocation.capValue),
          capUnit: allocation.capUnit ?? "requests",
        },
      ])
    ),
  };
}

function formatAmount(value: number): string {
  return value <= Number.EPSILON ? "unset" : value.toLocaleString(undefined, { maximumFractionDigits: 4 });
}

const scheduleExample = `[
  {
    "label": "Office hours",
    "days": [1, 2, 3, 4, 5],
    "startMinute": 540,
    "endMinute": 1080,
    "timezone": "America/Sao_Paulo",
    "mode": "allow",
    "reserves": [{ "window": "weekly", "percent": 30 }],
    "budgetValue": 500,
    "budgetUnit": "requests",
    "budgetWindow": "daily"
  }
]`;

function PoolSchedules({ poolId }: { poolId: string }) {
  const [text, setText] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  useEffect(() => {
    let active = true;
    void listRustQuotaSchedules(poolId)
      .then((schedules) => {
        if (active) setText(JSON.stringify(schedules, null, 2));
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load schedules");
      });
    return () => {
      active = false;
    };
  }, [poolId]);

  const save = async () => {
    setError("");
    setNotice("");
    try {
      const parsed: unknown = JSON.parse(text.trim() === "" ? "[]" : text);
      if (!Array.isArray(parsed)) throw new Error("Schedules must be a JSON array.");
      const saved = await replaceRustQuotaSchedules(poolId, parsed);
      setText(JSON.stringify(saved, null, 2));
      setNotice("Schedules saved.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Cannot save schedules");
    }
  };

  return (
    <div className="space-y-2">
      <SectionTitle as="h3">Schedules</SectionTitle>
      <p className="text-xs text-ink-muted">
        When the pool may be used: days 0 (Sunday) to 6, minutes from midnight in the zone (an end at
        or before the start wraps past midnight). A block window wins over allow windows; with allow
        windows the pool is closed outside them. Reserves keep a share of the account free; a budget
        caps the gateway&apos;s own use inside the window. Changing the pool&apos;s connections clears them.
      </p>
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
      <TextArea
        className="font-mono text-xs"
        rows={8}
        aria-label="Schedules (JSON)"
        placeholder={scheduleExample}
        value={text}
        onChange={(event) => setText(event.target.value)}
      />
      <Button variant="secondary" type="button" onClick={() => void save()}>
        Save schedules
      </Button>
    </div>
  );
}

function KeyModels({ id, label }: { id: string; label: string }) {
  const [models, setModels] = useState<string[] | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  async function preview() {
    if (models) {
      setModels(null);
      return;
    }
    setLoading(true);
    setError("");
    try {
      setModels(await listRustQuotaKeyModels(id));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Cannot load quota models.");
    } finally {
      setLoading(false);
    }
  }
  return (
    <div className="space-y-2">
      <Button type="button" variant="secondary" disabled={loading} aria-expanded={!!models}
        onClick={() => void preview()}>
        {loading ? "Loading models…" : models ? "Hide models" : "View models"} · {label}
      </Button>
      {error && <Feedback as="p" role="alert">{error}</Feedback>}
      {models && (models.length ? (
        <ul className="space-y-1 break-all font-mono text-xs">
          {models.map((model) => <li key={model}>{model}</li>)}
        </ul>
      ) : <p className="text-sm text-ink-muted">No quota models available for this key.</p>)}
    </div>
  );
}

function PoolDetails({ pool, keys }: { pool: RustQuotaPool; keys: RustClientKey[] }) {
  const [plan, setPlan] = useState<RustQuotaPlan | null>(null);
  const [dimensions, setDimensions] = useState<RustQuotaDimension[]>([]);
  const [usage, setUsage] = useState<RustQuotaPoolUsage | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const fetchDetails = useCallback(
    () => Promise.all([readRustQuotaPlan(pool.connectionId), readRustQuotaPoolUsage(pool.id)]),
    [pool.connectionId, pool.id]
  );

  useEffect(() => {
    let active = true;
    void fetchDetails()
      .then(([nextPlan, nextUsage]) => {
        if (!active) return;
        setPlan(nextPlan);
        setDimensions(nextPlan.dimensions);
        setUsage(nextUsage);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load the pool plan");
      });
    return () => {
      active = false;
    };
  }, [fetchDetails]);

  const refresh = async () => {
    const [nextPlan, nextUsage] = await fetchDetails();
    setPlan(nextPlan);
    setDimensions(nextPlan.dimensions);
    setUsage(nextUsage);
  };

  const label = (keyId: string) => keys.find((key) => key.id === keyId)?.label ?? keyId;

  const savePlan = async () => {
    setError("");
    setNotice("");
    try {
      if (dimensions.some((dimension) => !(dimension.limit > 0))) {
        throw new Error("Every limit must be positive.");
      }
      if (dimensions.length === 0) await deleteRustQuotaPlan(pool.connectionId);
      else await replaceRustQuotaPlan(pool.connectionId, dimensions);
      await refresh();
      setNotice("Plan saved.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Cannot save the plan");
    }
  };

  return (
    <Surface className="space-y-3 p-3">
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
      <SectionTitle as="h3">
        Plan of {pool.connectionId}
        {plan ? ` (${plan.provider}, ${plan.connectionId ? "manual override" : "catalog"})` : ""}
      </SectionTitle>
      <p className="text-xs text-ink-muted">
        Limits are per connection; the pool holds each limit once per member connection.
      </p>
      {dimensions.map((dimension, index) => (
        <div key={index} className="grid gap-2 md:grid-cols-4">
          <SelectField
            value={dimension.unit}
            onChange={(event) =>
              setDimensions(
                dimensions.map((item, at) =>
                  at === index ? { ...item, unit: event.target.value as RustQuotaUnit } : item
                )
              )
            }
          >
            {units.map((unit) => (
              <option key={unit}>{unit}</option>
            ))}
          </SelectField>
          <SelectField
            value={dimension.window}
            onChange={(event) =>
              setDimensions(
                dimensions.map((item, at) =>
                  at === index ? { ...item, window: event.target.value as RustQuotaWindow } : item
                )
              )
            }
          >
            {windows.map((span) => (
              <option key={span}>{span}</option>
            ))}
          </SelectField>
          <TextInput
            inputMode="decimal"
            value={dimension.limit <= Number.EPSILON ? "" : String(dimension.limit)}
            placeholder="limit"
            onChange={(event) =>
              setDimensions(
                dimensions.map((item, at) =>
                  at === index ? { ...item, limit: Number(event.target.value) } : item
                )
              )
            }
          />
          <Button variant="danger"
            type="button"
            onClick={() => setDimensions(dimensions.filter((_, at) => at !== index))}
          >
            Remove
          </Button>
        </div>
      ))}
      <div className="flex gap-2">
        <Button variant="secondary"
          type="button"
          onClick={() =>
            setDimensions([...dimensions, { unit: "requests", window: "hourly", limit: 1 }])
          }
        >
          Add limit
        </Button>
        <Button variant="secondary" type="button" onClick={() => void savePlan()}>
          Save plan
        </Button>
      </div>
      <PoolSchedules poolId={pool.id} />
      {usage && usage.dimensions.length > 0 && (
        <DataTable className="w-full text-left text-sm">
          <TableHeader>
            <TableRow>
              <TableHeading className="p-2">Window</TableHeading>
              <TableHeading className="p-2">Pool used / limit</TableHeading>
              <TableHeading className="p-2">Per key (used / fair share)</TableHeading>
            </TableRow>
          </TableHeader>
          <tbody>
            {usage.dimensions.map((dimension) => (
              <TableRow key={`${dimension.unit}:${dimension.window}`} className="border-t border-elevation-base-border">
                <TableCell className="p-2">
                  {dimension.unit} · {dimension.window}
                </TableCell>
                <TableCell className="p-2">
                  {formatAmount(dimension.consumedTotal)} / {formatAmount(dimension.limit)}
                </TableCell>
                <TableCell className="p-2">
                  {dimension.perKey.map((entry) => (
                    <div key={entry.apiKeyId} className={entry.borrowing ? "text-feedback-warning-foreground" : ""}>
                      {label(entry.apiKeyId)}: {formatAmount(entry.consumed)} /{" "}
                      {formatAmount(entry.fairShare)}
                      {entry.borrowing ? " (borrowing)" : ""}
                    </div>
                  ))}
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </DataTable>
      )}
    </Surface>
  );
}

export default function QuotaShare() {
  const { askConfirmation, requestText } = useDashboardDialogs();
  const [groups, setGroups] = useState<RustQuotaGroup[]>([]);
  const [pools, setPools] = useState<RustQuotaPool[]>([]);
  const [providers, setProviders] = useState<RustProvider[]>([]);
  const [keys, setKeys] = useState<RustClientKey[]>([]);
  const [scopes, setScopes] = useState<Array<{ apiKeyId: string; allowedQuotas: string[] }>>([]);
  const [draft, setDraft] = useState<Draft>(emptyDraft);
  const [groupName, setGroupName] = useState("");
  const [open, setOpen] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const fetchAll = useCallback(
    () =>
      Promise.all([
        listRustQuotaGroups(),
        listRustQuotaPools(),
        listRustProviders(),
        listRustClientKeys(),
        listRustQuotaKeyScopes(),
      ]),
    []
  );

  useEffect(() => {
    let active = true;
    void fetchAll()
      .then(([groupRows, poolRows, providerRows, keyRows, scopeRows]) => {
        if (!active) return;
        setGroups(groupRows);
        setPools(poolRows);
        setProviders(providerRows);
        setKeys(keyRows);
        setScopes(scopeRows);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load quota pools");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [fetchAll]);

  const load = async () => {
    const [groupRows, poolRows, providerRows, keyRows, scopeRows] = await fetchAll();
    setGroups(groupRows);
    setPools(poolRows);
    setProviders(providerRows);
    setKeys(keyRows);
    setScopes(scopeRows);
  };

  const isExclusive = (pool: RustQuotaPool) =>
    pool.allocations.some((allocation) =>
      scopes.some(
        (scope) => scope.apiKeyId === allocation.apiKeyId && scope.allowedQuotas.includes(pool.id)
      )
    );

  const run = async (action: () => Promise<void>, done: string) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
      await load();
      setNotice(done);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Request failed");
    } finally {
      setBusy(false);
    }
  };

  const save = () =>
    run(async () => {
      if (!draft.name.trim() || draft.name.trim().length > 120) {
        throw new Error("Pool name must contain between 1 and 120 characters.");
      }
      if (draft.connectionIds.length === 0) throw new Error("Choose at least one connection.");
      const input = {
        connectionId: draft.connectionIds[0],
        connectionIds: draft.connectionIds,
        name: draft.name.trim(),
        groupId: draft.groupId,
        allocations: allocations(draft),
      };
      // Like the legacy wizard: create, then set the exclusivity.
      const poolId = draft.id ?? (await createRustQuotaPool(input)).id;
      await updateRustQuotaPool(poolId, { ...input, exclusive: draft.exclusive });
      setDraft(emptyDraft);
    }, "Quota pool saved.");

  const providerOf = (id: string) => providers.find((provider) => provider.id === id)?.provider;
  const poolProvider = draft.connectionIds.length ? providerOf(draft.connectionIds[0]) : undefined;

  if (loading) return <main className="p-6"><LoadingStatus>Loading quota pools…</LoadingStatus></main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <PageTitle>Quota sharing</PageTitle>
        <p className="mt-1 max-w-3xl text-sm text-ink-muted">
          Share provider connections between client keys. Each key gets a weighted share of the
          connection plan; hard keys stop at their share once the account is saturated, soft keys
          go past it, burst keys use any capacity left. An absolute cap always holds.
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

      <Surface as="section" className="space-y-3 p-4">
        <SectionTitle>Groups</SectionTitle>
        <div className="flex flex-wrap gap-2">
          {groups.map((group) => (
            <span key={group.id} className="flex items-center gap-2 rounded border border-elevation-base-border px-2 py-1 text-sm">
              {group.name}
              <Button variant="secondary"
                type="button"
                disabled={busy}
                onClick={async () => {
                  const name = await requestText("Rename group", group.name);
                  if (name) void run(() => renameRustQuotaGroup(group.id, name), "Group renamed.");
                }}
              >
                Rename
              </Button>
              <Button variant="danger"
                type="button"
                disabled={busy}
                onClick={() => void run(() => deleteRustQuotaGroup(group.id), "Group deleted.")}
              >
                Delete
              </Button>
            </span>
          ))}
        </div>
        <div className="flex gap-2">
          <TextInput
            placeholder="New group name"
            value={groupName}
            onChange={(event) => setGroupName(event.target.value)}
          />
          <Button variant="secondary"
            type="button"
            disabled={busy || !groupName.trim()}
            onClick={() =>
              void run(async () => {
                await createRustQuotaGroup(groupName.trim());
                setGroupName("");
              }, "Group created.")
            }
          >
            Add group
          </Button>
        </div>
      </Surface>

      <Surface as="section" className="space-y-4 p-4">
        <SectionTitle>{draft.id ? `Edit ${draft.name}` : "Create a pool"}</SectionTitle>
        <div className="grid gap-3 md:grid-cols-2">
          <FieldLabel className="text-sm">
            Name
            <TextInput
              value={draft.name}
              onChange={(event) => setDraft({ ...draft, name: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Group
            <SelectField
              value={draft.groupId}
              onChange={(event) => setDraft({ ...draft, groupId: event.target.value })}
            >
              {groups.map((group) => (
                <option key={group.id} value={group.id}>
                  {group.name}
                </option>
              ))}
            </SelectField>
          </FieldLabel>
        </div>
        <FieldGroup className="space-y-2">
          <FieldLegend className="text-sm font-medium">Connections (one provider; the first is primary)</FieldLegend>
          <div className="flex flex-wrap gap-3">
            {providers
              .filter((provider) => !poolProvider || provider.provider === poolProvider)
              .map((provider) => (
                <FieldLabel key={provider.id} className="flex items-center gap-2 text-sm">
                  <TextInput
                    type="checkbox"
                    checked={draft.connectionIds.includes(provider.id)}
                    onChange={(event) =>
                      setDraft({
                        ...draft,
                        connectionIds: event.target.checked
                          ? [...draft.connectionIds, provider.id]
                          : draft.connectionIds.filter((id) => id !== provider.id),
                      })
                    }
                  />
                  {provider.id} ({provider.provider})
                </FieldLabel>
              ))}
          </div>
        </FieldGroup>
        <FieldGroup className="space-y-2">
          <FieldLegend className="text-sm font-medium">Client keys</FieldLegend>
          <FieldLabel className="flex items-center gap-2 text-sm">
            <TextInput
              type="checkbox"
              checked={draft.exclusive}
              onChange={(event) => setDraft({ ...draft, exclusive: event.target.checked })}
            />
            Exclusive: these keys may only use this pool group&apos;s qtSd/&lt;group&gt;/&lt;provider&gt;/&lt;model&gt; models
          </FieldLabel>
          <p className="text-xs text-ink-muted">
            Weights are percentages of the pool; when every weight is 0 the keys split it equally.
          </p>
          {keys.map((key) => {
            const entry = draft.allocations[key.id];
            const set = (next: AllocationDraft | null) => {
              const rest = { ...draft.allocations };
              if (next) rest[key.id] = next;
              else delete rest[key.id];
              setDraft({ ...draft, allocations: rest });
            };
            return (
              <div key={key.id} className="grid items-center gap-2 md:grid-cols-5">
                <FieldLabel className="flex items-center gap-2 text-sm">
                  <TextInput
                    type="checkbox"
                    checked={Boolean(entry)}
                    onChange={(event) =>
                      set(
                        event.target.checked
                          ? { weight: "0", policy: "hard", cap: "", capUnit: "requests" }
                          : null
                      )
                    }
                  />
                  {key.label}
                </FieldLabel>
                {entry && (
                  <>
                    <TextInput
                      inputMode="decimal"
                      aria-label={`${key.label} weight`}
                      value={entry.weight}
                      onChange={(event) => set({ ...entry, weight: event.target.value })}
                    />
                    <SelectField
                      aria-label={`${key.label} policy`}
                      value={entry.policy}
                      onChange={(event) => set({ ...entry, policy: event.target.value as RustQuotaPolicy })}
                    >
                      {policies.map((policy) => (
                        <option key={policy}>{policy}</option>
                      ))}
                    </SelectField>
                    <TextInput
                      inputMode="decimal"
                      placeholder="cap (optional)"
                      aria-label={`${key.label} cap`}
                      value={entry.cap}
                      onChange={(event) => set({ ...entry, cap: event.target.value })}
                    />
                    <SelectField
                      aria-label={`${key.label} cap unit`}
                      value={entry.capUnit}
                      onChange={(event) => set({ ...entry, capUnit: event.target.value as RustQuotaUnit })}
                    >
                      {units.map((unit) => (
                        <option key={unit}>{unit}</option>
                      ))}
                    </SelectField>
                  </>
                )}
              </div>
            );
          })}
        </FieldGroup>
        <div className="flex justify-end gap-2">
          {draft.id && (
            <Button variant="secondary" type="button" onClick={() => setDraft(emptyDraft)}>
              Cancel
            </Button>
          )}
          <Button variant="secondary" type="button" disabled={busy} onClick={() => void save()}>
            {busy ? "Saving…" : "Save pool"}
          </Button>
        </div>
      </Surface>

      <section className="space-y-3">
        {pools.map((pool) => (
          <Surface as="article" key={pool.id} className="space-y-2 p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <strong>{pool.name}</strong>
                <div className="text-xs text-ink-muted">
                  {groups.find((group) => group.id === pool.groupId)?.name ?? pool.groupId} ·{" "}
                  {pool.connectionIds.join(", ")} · {pool.allocations.length} key(s)
                </div>
              </div>
              <div className="flex gap-2">
                <Button variant="secondary" type="button" onClick={() => setOpen(open === pool.id ? null : pool.id)}>
                  {open === pool.id ? "Hide plan" : "Plan and usage"}
                </Button>
                <Button variant="secondary" type="button" onClick={() => setDraft(fromPool(pool, isExclusive(pool)))}>
                  Edit
                </Button>
                <Button variant="danger"
                  type="button"
                  disabled={busy}
                  onClick={async () => {
                    if (await askConfirmation(`Delete quota pool “${pool.name}”?`)) {
                      void run(() => deleteRustQuotaPool(pool.id), "Quota pool deleted.");
                    }
                  }}
                >
                  Delete
                </Button>
              </div>
            </div>
            {open === pool.id && (
              <>
                {scopes.filter((scope) => scope.allowedQuotas.includes(pool.id)).map((scope) => (
                  <KeyModels
                    key={JSON.stringify([scope, pool.connectionIds])}
                    id={scope.apiKeyId}
                    label={keys.find((key) => key.id === scope.apiKeyId)?.label ?? scope.apiKeyId}
                  />
                ))}
                <PoolDetails pool={pool} keys={keys} />
              </>
            )}
          </Surface>
        ))}
        {pools.length === 0 && <p className="text-ink-muted">No quota pools configured.</p>}
      </section>
    </main>
  );
}
