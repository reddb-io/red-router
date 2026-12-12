import { useCallback, useEffect, useState, type FormEvent } from "react";
import { listRustAuditEvents, type RustAuditEvent, type RustAuditQuery } from "./api/browserClient";
import {
  Button,
  DataTable,
  Dialog,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SectionTitle,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";


const PAGE_SIZE = 50;

type Filters = {
  action: string;
  actor: string;
  target: string;
  resourceType: string;
  status: string;
  requestId: string;
};

const emptyFilters: Filters = {
  action: "",
  actor: "",
  target: "",
  resourceType: "",
  status: "",
  requestId: "",
};

function formatDate(value: string) {
  const date = new Date(value);
  return Number.isNaN(date.valueOf()) ? value : date.toLocaleString();
}

function formatJson(value: unknown) {
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

export default function AuditLog() {
  const [events, setEvents] = useState<RustAuditEvent[]>([]);
  const [total, setTotal] = useState(0);
  const [offset, setOffset] = useState(0);
  const [filters, setFilters] = useState<Filters>(emptyFilters);
  const [applied, setApplied] = useState<Filters>(emptyFilters);
  const [selected, setSelected] = useState<RustAuditEvent | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [refreshVersion, setRefreshVersion] = useState(0);

  const fetchPage = useCallback(async () => {
    const query: RustAuditQuery = {
      limit: PAGE_SIZE,
      offset,
      action: applied.action.trim() || undefined,
      actor: applied.actor.trim() || undefined,
      target: applied.target.trim() || undefined,
      resourceType: applied.resourceType.trim() || undefined,
      status: applied.status.trim() || undefined,
      requestId: applied.requestId.trim() || undefined,
    };
    return listRustAuditEvents(query);
  }, [applied, offset]);

  useEffect(() => {
    let active = true;
    void fetchPage()
      .then((page) => {
        if (!active) return;
        setEvents(page.events);
        setTotal(page.total);
        setError("");
      })
      .catch((cause: unknown) => {
        if (!active) return;
        setError(cause instanceof Error ? cause.message : "Could not load the audit log.");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [fetchPage, refreshVersion]);

  function refresh() {
    setLoading(true);
    setError("");
    setRefreshVersion((current) => current + 1);
  }

  function applyFilters(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setLoading(true);
    setError("");
    setOffset(0);
    setApplied(filters);
    setRefreshVersion((current) => current + 1);
  }

  function clearFilters() {
    setLoading(true);
    setError("");
    setFilters(emptyFilters);
    setApplied(emptyFilters);
    setOffset(0);
    setRefreshVersion((current) => current + 1);
  }

  function exportPage() {
    const blob = new Blob([JSON.stringify(events, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = `red-router-audit-${new Date().toISOString()}.json`;
    link.click();
    URL.revokeObjectURL(url);
  }

  return (
    <section className="mx-auto max-w-7xl space-y-5 p-6">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <PageTitle>Audit log</PageTitle>
          <p className="mt-1 text-ink-muted">
            History of configuration, identity, routing and API key changes.
          </p>
          <p className="mt-1 text-sm text-ink-muted">
            Showing {events.length} of {total} matching events.
          </p>
        </div>
        <div className="flex gap-3">
          <Button variant="secondary" type="button" disabled={loading} onClick={refresh}>
            Refresh
          </Button>
          <Button variant="secondary" type="button" disabled={events.length === 0} onClick={exportPage}>
            Export page
          </Button>
        </div>
      </div>

      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}

      <form
        className="grid gap-3 rounded border border-elevation-base-border p-4 md:grid-cols-2 xl:grid-cols-6"
        onSubmit={applyFilters}
      >
        {(
          [
            ["Action", "action"],
            ["Actor", "actor"],
            ["Target", "target"],
            ["Resource type", "resourceType"],
            ["Status", "status"],
            ["Request ID", "requestId"],
          ] as const
        ).map(([label, key]) => (
          <FieldLabel className="block" key={key}>
            {label}
            <TextInput
              value={filters[key]}
              onChange={(event) =>
                setFilters((current) => ({ ...current, [key]: event.target.value }))
              }
            />
          </FieldLabel>
        ))}
        <div className="flex gap-3 md:col-span-2 xl:col-span-6">
          <Button type="submit" disabled={loading}>
            Apply filters
          </Button>
          <Button variant="secondary" type="button" disabled={loading} onClick={clearFilters}>
            Clear
          </Button>
        </div>
      </form>

      {loading ? (
        <LoadingStatus>Loading…</LoadingStatus>
      ) : events.length === 0 ? (
        <p>No audit events match the current filters.</p>
      ) : (
        <div className="overflow-x-auto">
          <DataTable className="w-full border-collapse text-left">
            <TableHeader>
              <TableRow>
                <TableHeading className="border-b border-elevation-base-border p-2">Time</TableHeading>
                <TableHeading className="border-b border-elevation-base-border p-2">Action</TableHeading>
                <TableHeading className="border-b border-elevation-base-border p-2">Actor</TableHeading>
                <TableHeading className="border-b border-elevation-base-border p-2">Organization</TableHeading>
                <TableHeading className="border-b border-elevation-base-border p-2">Target</TableHeading>
                <TableHeading className="border-b border-elevation-base-border p-2">Status</TableHeading>
                <TableHeading className="border-b border-elevation-base-border p-2">Details</TableHeading>
              </TableRow>
            </TableHeader>
            <tbody>
              {events.map((event) => (
                <TableRow key={event.id}>
                  <TableCell className="whitespace-nowrap border-b border-elevation-base-border p-2">
                    {formatDate(event.timestamp)}
                  </TableCell>
                  <TableCell className="border-b border-elevation-base-border p-2">{event.action}</TableCell>
                  <TableCell className="max-w-xs break-all border-b border-elevation-base-border p-2">{event.actor}</TableCell>
                  <TableCell className="border-b border-elevation-base-border p-2">{event.tenantId}</TableCell>
                  <TableCell className="border-b border-elevation-base-border p-2">
                    <span className="block">{event.target}</span>
                    <span className="text-xs text-ink-muted">{event.resourceType}</span>
                  </TableCell>
                  <TableCell className="border-b border-elevation-base-border p-2">{event.status}</TableCell>
                  <TableCell className="border-b border-elevation-base-border p-2">
                    <Button variant="secondary" type="button" onClick={() => setSelected(event)}>
                      Inspect
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </tbody>
          </DataTable>
        </div>
      )}

      <div className="flex items-center justify-between gap-4">
        <Button variant="secondary"
          type="button"
          disabled={loading || offset === 0}
          onClick={() => {
            setLoading(true);
            setError("");
            setOffset((current) => Math.max(0, current - PAGE_SIZE));
          }}
        >
          Previous
        </Button>
        <span>
          {total === 0 ? 0 : offset + 1}–{Math.min(offset + events.length, total)} of {total}
        </span>
        <Button variant="secondary"
          type="button"
          disabled={loading || offset + events.length >= total}
          onClick={() => {
            setLoading(true);
            setError("");
            setOffset((current) => current + PAGE_SIZE);
          }}
        >
          Next
        </Button>
      </div>

      {selected && (
        <Dialog size="lg" aria-labelledby="audit-event-title" onDismiss={() => setSelected(null)}>
            <div className="flex items-start justify-between gap-4">
              <div>
                <SectionTitle id="audit-event-title">
                  {selected.action}
                </SectionTitle>
                <p className="break-all text-sm text-ink-muted">{selected.id}</p>
              </div>
              <Button variant="secondary" type="button" onClick={() => setSelected(null)}>
                Close
              </Button>
            </div>
            <dl className="mt-4 grid gap-2 sm:grid-cols-[10rem_1fr]">
              <dt>Timestamp</dt>
              <dd>{formatDate(selected.timestamp)}</dd>
              <dt>Actor</dt>
              <dd className="break-all">{selected.actor}</dd>
              <dt>Organization</dt>
              <dd>{selected.tenantId}</dd>
              <dt>Target</dt>
              <dd className="break-all">{selected.target}</dd>
              <dt>Resource</dt>
              <dd>{selected.resourceType}</dd>
              <dt>Status</dt>
              <dd>{selected.status}</dd>
              <dt>Request ID</dt>
              <dd className="break-all">{selected.requestId || "—"}</dd>
            </dl>
            <SectionTitle as="h3" className="mt-5">Details</SectionTitle>
            <pre className="mt-2 overflow-auto rounded bg-background p-3 text-xs">
              {formatJson(selected.details)}
            </pre>
          </Dialog>
      )}
    </section>
  );
}
