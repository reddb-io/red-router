import { useDashboardDialogs } from "./DashboardDialogs";
import { useCallback, useEffect, useState } from "react";
import {
  createRustSharedBudget,
  deleteRustSharedBudget,
  listRustClientKeys,
  listRustSharedBudgets,
  replaceRustSharedBudget,
  type RustClientKey,
  type RustSharedBudget,
  type RustSharedBudgetDuration,
  type RustSharedBudgetInput,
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
  TextInput,
} from "./components";


type Draft = {
  id: string | null;
  tenantId: string;
  name: string;
  maximum: string;
  reservation: string;
  warning: string;
  duration: RustSharedBudgetDuration;
  enabled: boolean;
  keyIds: string[];
  tags: string;
  users: string;
};

const emptyDraft: Draft = {
  id: null,
  tenantId: "red",
  name: "",
  maximum: "",
  reservation: "0.10",
  warning: "",
  duration: "monthly",
  enabled: true,
  keyIds: [],
  tags: "",
  users: "",
};

function input(draft: Draft): RustSharedBudgetInput {
  const max = Number(draft.maximum);
  const reservation = Number(draft.reservation);
  if (!draft.name.trim() || draft.name.trim().length > 128) {
    throw new Error("Budget name must contain between 1 and 128 characters.");
  }
  if (!Number.isFinite(max) || max <= 0) throw new Error("Maximum spend must be positive.");
  if (!Number.isFinite(reservation) || reservation <= 0 || reservation > max) {
    throw new Error("Reservation must be positive and cannot exceed the budget.");
  }
  const warning = draft.warning.trim() === "" ? null : Number(draft.warning);
  if (warning !== null && (!Number.isFinite(warning) || warning <= 0 || warning > max)) {
    throw new Error("Warning spend must be positive and cannot exceed the budget.");
  }
  return {
    tenant_id: draft.tenantId.trim() || "red",
    name: draft.name.trim(),
    max_spend_usd: max,
    reservation_spend_usd: reservation,
    soft_spend_usd: warning,
    duration: draft.duration,
    enabled: draft.enabled,
    key_ids: draft.keyIds,
    tags: draft.tags
      .split(",")
      .map((tag) => tag.trim().toLowerCase())
      .filter(Boolean),
    users: draft.users
      .split(",")
      .map((user) => user.trim())
      .filter(Boolean),
  };
}

function fromBudget(budget: RustSharedBudget): Draft {
  return {
    id: budget.id,
    tenantId: budget.tenant_id,
    name: budget.name,
    maximum: String(budget.max_spend_usd),
    reservation: String(budget.reservation_spend_usd),
    warning: budget.soft_spend_usd === null ? "" : String(budget.soft_spend_usd),
    duration: budget.duration,
    enabled: budget.enabled,
    keyIds: budget.key_ids,
    tags: budget.tags.join(", "),
    users: budget.users.join(", "),
  };
}

export default function SharedBudgets() {
  const { askConfirmation } = useDashboardDialogs();
  const [budgets, setBudgets] = useState<RustSharedBudget[]>([]);
  const [keys, setKeys] = useState<RustClientKey[]>([]);
  const [draft, setDraft] = useState<Draft>(emptyDraft);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const load = useCallback(() => Promise.all([listRustSharedBudgets(), listRustClientKeys()]), []);

  useEffect(() => {
    let active = true;
    void load()
      .then(([budgetRows, keyRows]) => {
        if (!active) return;
        setBudgets(budgetRows);
        setKeys(keyRows);
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Cannot load budgets");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [load]);

  const save = async () => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const payload = input(draft);
      if (draft.id) await replaceRustSharedBudget(draft.id, payload);
      else await createRustSharedBudget(payload);
      setDraft(emptyDraft);
      const [budgetRows, keyRows] = await load();
      setBudgets(budgetRows);
      setKeys(keyRows);
      setNotice("Shared budget saved.");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Cannot save budget");
    } finally {
      setBusy(false);
    }
  };

  const remove = async (budget: RustSharedBudget) => {
    if (!await askConfirmation(`Delete shared budget “${budget.name}”?`)) return;
    setBusy(true);
    setError("");
    try {
      await deleteRustSharedBudget(budget.id);
      if (draft.id === budget.id) setDraft(emptyDraft);
      const [budgetRows, keyRows] = await load();
      setBudgets(budgetRows);
      setKeys(keyRows);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Cannot delete budget");
    } finally {
      setBusy(false);
    }
  };

  if (loading) return <main className="p-6"><LoadingStatus>Loading shared budgets…</LoadingStatus></main>;
  return (
    <main className="space-y-6 p-4 md:p-6" id="main-content">
      <header>
        <PageTitle>Shared budgets</PageTitle>
        <p className="mt-1 max-w-3xl text-sm text-ink-muted">
          Enforce one spend ceiling across an organization, client keys, request tags, or end users.
          Requests and reservations are accounted for across proxy processes.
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

      <Surface as="section" className="space-y-4 p-4">
        <SectionTitle>{draft.id ? `Edit ${draft.name}` : "Create a budget"}</SectionTitle>
        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-5">
          <FieldLabel className="text-sm">
            Name
            <TextInput
              value={draft.name}
              onChange={(event) => setDraft({ ...draft, name: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Organization
            <TextInput
              value={draft.tenantId}
              disabled={Boolean(draft.id)}
              onChange={(event) => setDraft({ ...draft, tenantId: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Maximum USD
            <TextInput
              inputMode="decimal"
              value={draft.maximum}
              onChange={(event) => setDraft({ ...draft, maximum: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Per-request hold USD
            <TextInput
              inputMode="decimal"
              value={draft.reservation}
              onChange={(event) => setDraft({ ...draft, reservation: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Warning at USD
            <TextInput
              inputMode="decimal"
              placeholder="80% of maximum"
              value={draft.warning}
              onChange={(event) => setDraft({ ...draft, warning: event.target.value })}
            />
          </FieldLabel>
          <FieldLabel className="text-sm">
            Window
            <SelectField
              value={draft.duration}
              onChange={(event) =>
                setDraft({ ...draft, duration: event.target.value as RustSharedBudgetDuration })
              }
            >
              <option value="daily">Daily (UTC)</option>
              <option value="monthly">Monthly (UTC)</option>
              <option value="total">Lifetime</option>
            </SelectField>
          </FieldLabel>
        </div>
        <FieldGroup className="space-y-2">
          <FieldLegend className="text-sm font-medium">Client keys</FieldLegend>
          <p className="text-xs text-ink-muted">
            No selection applies the budget to every key in the organization.
          </p>
          <div className="flex flex-wrap gap-3">
            {keys
              .filter((key) => key.tenant_id === draft.tenantId)
              .map((key) => (
                <FieldLabel key={key.id} className="flex items-center gap-2 text-sm">
                  <TextInput
                    type="checkbox"
                    checked={draft.keyIds.includes(key.id)}
                    onChange={(event) =>
                      setDraft({
                        ...draft,
                        keyIds: event.target.checked
                          ? [...draft.keyIds, key.id]
                          : draft.keyIds.filter((id) => id !== key.id),
                      })
                    }
                  />
                  {key.label}
                </FieldLabel>
              ))}
          </div>
        </FieldGroup>
        <div className="grid gap-3 md:grid-cols-2">
          <FieldLabel className="text-sm">
            Request tags
            <TextInput
              value={draft.tags}
              placeholder="team-a, production"
              onChange={(event) => setDraft({ ...draft, tags: event.target.value })}
            />
            <span className="text-xs text-ink-muted">
              Comma-separated; matches metadata.tags or x-red-router-tags.
            </span>
          </FieldLabel>
          <FieldLabel className="text-sm">
            End users
            <TextInput
              value={draft.users}
              placeholder="alice, service-account"
              onChange={(event) => setDraft({ ...draft, users: event.target.value })}
            />
            <span className="text-xs text-ink-muted">
              Comma-separated; matches body user or x-red-router-end-user.
            </span>
          </FieldLabel>
        </div>
        <FieldLabel className="flex items-center gap-2 text-sm">
          <TextInput
            type="checkbox"
            checked={draft.enabled}
            onChange={(event) => setDraft({ ...draft, enabled: event.target.checked })}
          />
          Enabled
        </FieldLabel>
        <div className="flex justify-end gap-2">
          {draft.id && (
            <Button variant="secondary" type="button" onClick={() => setDraft(emptyDraft)}>
              Cancel
            </Button>
          )}
          <Button variant="secondary" type="button" disabled={busy} onClick={() => void save()}>
            {busy ? "Saving…" : "Save budget"}
          </Button>
        </div>
      </Surface>

      <Surface as="section" className="overflow-x-auto">
        <DataTable className="w-full text-left text-sm">
          <TableHeader>
            <TableRow>
              <TableHeading className="p-3">Budget</TableHeading>
              <TableHeading className="p-3">Scope</TableHeading>
              <TableHeading className="p-3">Used + held</TableHeading>
              <TableHeading className="p-3">Window</TableHeading>
              <TableHeading className="p-3 text-right">Actions</TableHeading>
            </TableRow>
          </TableHeader>
          <tbody>
            {budgets.map((budget) => (
              <TableRow key={budget.id} className="border-t border-elevation-base-border">
                <TableCell className="p-3">
                  <strong>{budget.name}</strong>
                  <div className="text-xs text-ink-muted">
                    {budget.tenant_id} · {budget.enabled ? "enabled" : "disabled"}
                  </div>
                </TableCell>
                <TableCell className="p-3">
                  {budget.key_ids.length || budget.tags.length || budget.users.length
                    ? [
                        budget.key_ids.length && `${budget.key_ids.length} key(s)`,
                        budget.tags.length && `${budget.tags.length} tag(s)`,
                        budget.users.length && `${budget.users.length} user(s)`,
                      ]
                        .filter(Boolean)
                        .join(" · ")
                    : "All organization keys"}
                </TableCell>
                <TableCell className="p-3">
                  ${budget.spent_usd.toFixed(4)} + ${budget.reserved_usd.toFixed(4)} / $
                  {budget.max_spend_usd.toFixed(2)}
                  <div className="text-xs text-ink-muted">
                    warns at ${budget.effective_soft_spend_usd.toFixed(2)}
                  </div>
                </TableCell>
                <TableCell className="p-3">
                  {budget.duration}
                  {budget.reset_at_unix_ms
                    ? ` · resets ${new Date(budget.reset_at_unix_ms).toLocaleString()}`
                    : ""}
                </TableCell>
                <TableCell className="p-3">
                  <div className="flex justify-end gap-2">
                    <Button variant="secondary" type="button" onClick={() => setDraft(fromBudget(budget))}>
                      Edit
                    </Button>
                    <Button variant="danger"
                      type="button"
                      disabled={busy}
                      onClick={() => void remove(budget)}
                    >
                      Delete
                    </Button>
                  </div>
                </TableCell>
              </TableRow>
            ))}
            {budgets.length === 0 && (
              <TableRow>
                <TableCell className="p-6 text-ink-muted" colSpan={5}>
                  No shared budgets configured.
                </TableCell>
              </TableRow>
            )}
          </tbody>
        </DataTable>
      </Surface>
    </main>
  );
}
