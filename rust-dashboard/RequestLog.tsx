import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import InFlightRequests from "./InFlightRequests";
import ModelLatency from "./ModelLatency";
import RequestSummary from "./RequestSummary";
import RouteExplanation from "./RouteExplanation";
import {
  Button,
  DataTable,
  Feedback,
  FieldLabel,
  Link,
  LoadingStatus,
  PageTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";

type Usage = {
  tokens_input: number;
  tokens_output: number;
  tokens_cache_read: number;
  tokens_cache_creation: number;
  tokens_reasoning: number;
  amount_usd: number | null;
};
type Entry = {
  id: string;
  created_at_unix_ms: number;
  request_id: string;
  attempt: number;
  tenant_id: string;
  key_id: string;
  protocol: string;
  requested_model: string;
  model: string;
  provider: string;
  provider_id: string;
  status: number;
  error: string | null;
  duration_ms: number;
  ttft_ms: number | null;
  stream: boolean;
  usage: Usage | null;
};
type Page = { requests: Entry[]; next_cursor: string | null };
type Filters = { keyId: string; requestId: string; outcome: "" | "ok" | "error" };

function isPage(value: unknown): value is Page {
  if (!value || typeof value !== "object") return false;
  const page = value as Record<string, unknown>;
  return (
    Array.isArray(page.requests) &&
    (page.next_cursor === null || typeof page.next_cursor === "string")
  );
}

function usageText(usage: Usage | null): string {
  if (!usage) return "—";
  const reasoning = usage.tokens_reasoning
    ? ` / ${usage.tokens_reasoning.toLocaleString()} reasoning`
    : "";
  return `${usage.tokens_input.toLocaleString()} in / ${usage.tokens_output.toLocaleString()} out${reasoning}`;
}

function costText(usage: Usage | null): string {
  if (!usage) return "—";
  return usage.amount_usd === null ? "Unpriced" : `$${usage.amount_usd.toFixed(6)}`;
}

export default function RequestLog({ trace = false }: { trace?: boolean } = {}) {
  const [draft, setDraft] = useState<Filters>({ keyId: "", requestId: "", outcome: "" });
  const [selection, setSelection] = useState<{ filters: Filters; cursor: string | null }>({
    filters: { keyId: "", requestId: "", outcome: "" },
    cursor: null,
  });
  const [page, setPage] = useState<Page | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const [refresh, setRefresh] = useState(0);
  const [explaining, setExplaining] = useState<string | null>(() => {
    const id = trace ? new URLSearchParams(window.location.search).get("id") : null;
    return id && /^[a-zA-Z0-9_-]{1,128}$/.test(id) ? id : null;
  });

  function explain(id: string | null) {
    setExplaining(id);
    if (!trace) return;
    const url = new URL(window.location.href);
    if (id) url.searchParams.set("id", id);
    else url.searchParams.delete("id");
    window.history.replaceState(window.history.state, "", url);
  }

  useEffect(() => {
    const controller = new AbortController();
    const query = new URLSearchParams({ limit: "50" });
    const { keyId, requestId, outcome } = selection.filters;
    if (keyId) query.set("key_id", keyId);
    if (requestId) query.set("request_id", requestId);
    if (outcome) query.set("outcome", outcome);
    if (selection.cursor) query.set("cursor", selection.cursor);
    rustAdminFetch(`/api/admin/request-log?${query}`, { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`Request log unavailable (${response.status})`);
        const data: unknown = await response.json();
        if (!isPage(data)) throw new Error("Invalid request log");
        if (!controller.signal.aborted) setPage(data);
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Request log unavailable");
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false);
      });
    return () => controller.abort();
  }, [selection, refresh]);

  const navigate = (next: { filters: Filters; cursor: string | null }) => {
    explain(null);
    setLoading(true);
    setError("");
    setSelection(next);
  };

  return (
    <section className="mx-auto flex w-full min-w-0 max-w-6xl flex-col gap-4 p-6">
      <PageTitle>{trace ? "Route trace" : "Request log"}</PageTitle>
      {trace ? (
        <p>
          Find a request ID and choose an attempt to inspect its provider, fallbacks and timing. You
          can share the selected trace with another administrator using the page URL.
        </p>
      ) : (
        <>
          <p>
            Every upstream attempt of the last 7 days, newest first · UTC. Attempts of one request
            share a request ID, so a fallback reads as consecutive attempts.
          </p>
          <RequestSummary refresh={refresh} />
          <InFlightRequests refresh={refresh} />
          <ModelLatency refresh={refresh} />
        </>
      )}
      <form
        className="flex flex-wrap items-end gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          navigate({
            filters: {
              keyId: draft.keyId.trim(),
              requestId: draft.requestId.trim(),
              outcome: draft.outcome,
            },
            cursor: null,
          });
        }}
      >
        <FieldLabel>
          API key ID{" "}
          <TextInput
            value={draft.keyId}
            onChange={(event) => setDraft({ ...draft, keyId: event.target.value })}
          />
        </FieldLabel>
        <FieldLabel>
          Request ID{" "}
          <TextInput
            value={draft.requestId}
            onChange={(event) => setDraft({ ...draft, requestId: event.target.value })}
          />
        </FieldLabel>
        <FieldLabel>
          Outcome{" "}
          <SelectField
            value={draft.outcome}
            onChange={(event) =>
              setDraft({ ...draft, outcome: event.target.value as Filters["outcome"] })
            }
          >
            <option value="">All</option>
            <option value="ok">Succeeded</option>
            <option value="error">Failed</option>
          </SelectField>
        </FieldLabel>
        <Button type="submit">Filter</Button>
        <Button
          variant="secondary"
          type="button"
          onClick={() => {
            setLoading(true);
            setError("");
            setRefresh((value) => value + 1);
          }}
        >
          Refresh
        </Button>
      </form>
      {explaining && <RouteExplanation id={explaining} onClose={() => explain(null)} />}
      {explaining && !trace && (
        <Link href={`/dashboard/analytics/route-trace?id=${encodeURIComponent(explaining)}`}>
          Open route trace
        </Link>
      )}
      {loading && <LoadingStatus>Loading requests…</LoadingStatus>}
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {!loading && !error && page && (
        <>
          <div className="overflow-x-auto">
            <DataTable className="w-full text-left text-sm">
              <TableHeader>
                <TableRow>
                  <TableHeading>Time (UTC)</TableHeading>
                  <TableHeading>Request / attempt</TableHeading>
                  <TableHeading>Model</TableHeading>
                  <TableHeading>Account</TableHeading>
                  <TableHeading>Status</TableHeading>
                  <TableHeading>Latency</TableHeading>
                  <TableHeading>Usage</TableHeading>
                  <TableHeading>Cost</TableHeading>
                </TableRow>
              </TableHeader>
              <tbody>
                {page.requests.map((entry) => (
                  <TableRow key={entry.id}>
                    <TableCell>{new Date(entry.created_at_unix_ms).toISOString()}</TableCell>
                    <TableCell>
                      <Button
                        variant="ghost"
                        type="button"
                        title="Show every attempt of this request"
                        onClick={() => {
                          const filters = {
                            keyId: "",
                            requestId: entry.request_id,
                            outcome: "" as const,
                          };
                          setDraft(filters);
                          navigate({ filters, cursor: null });
                        }}
                      >
                        {entry.request_id}
                      </Button>{" "}
                      #{entry.attempt}{" "}
                      <Button
                        variant="ghost"
                        type="button"
                        title="Explain why this request went where it went"
                        onClick={() => explain(entry.id)}
                      >
                        {trace ? "Trace" : "Explain"}
                      </Button>
                    </TableCell>
                    <TableCell>
                      {entry.requested_model === entry.model
                        ? entry.model
                        : `${entry.requested_model} → ${entry.model}`}
                      <br />
                      <small>
                        {entry.protocol}
                        {entry.stream ? " · stream" : ""}
                      </small>
                    </TableCell>
                    <TableCell>
                      {entry.provider_id || "—"}
                      {entry.provider && <small> ({entry.provider})</small>}
                    </TableCell>
                    <TableCell>
                      {entry.status}
                      {entry.error && <small> {entry.error}</small>}
                    </TableCell>
                    <TableCell>
                      {entry.duration_ms.toLocaleString()} ms
                      {entry.ttft_ms !== null && (
                        <>
                          <br />
                          <small>first chunk {entry.ttft_ms.toLocaleString()} ms</small>
                        </>
                      )}
                    </TableCell>
                    <TableCell>{usageText(entry.usage)}</TableCell>
                    <TableCell>{costText(entry.usage)}</TableCell>
                  </TableRow>
                ))}
              </tbody>
            </DataTable>
          </div>
          {page.requests.length === 0 && <p>No requests in this period.</p>}
          <div className="flex gap-4">
            {selection.cursor && (
              <Button
                variant="secondary"
                type="button"
                onClick={() => navigate({ ...selection, cursor: null })}
              >
                First page
              </Button>
            )}
            {page.next_cursor && (
              <Button
                variant="secondary"
                type="button"
                onClick={() => navigate({ ...selection, cursor: page.next_cursor })}
              >
                Next page
              </Button>
            )}
          </div>
        </>
      )}
    </section>
  );
}
