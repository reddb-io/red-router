import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import {
  Button,
  DataTable,
  EmptyState,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";


type Entry = {
  row_id: string;
  key_id: string;
  tenant_id: string | null;
  provider: string;
  model: string;
  timestamp: string;
  tokens_input: string;
  tokens_output: string;
  tokens_reasoning: string;
  amount_usd: number;
  pricing_known: boolean;
  success: boolean;
};
type Page = { available: boolean; entries: Entry[]; next_cursor: string | null };

export default function LegacyUsage() {
  const [filter, setFilter] = useState("");
  const [selection, setSelection] = useState<{ key: string; cursor: string | null }>({
    key: "",
    cursor: null,
  });
  const [page, setPage] = useState<Page | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    const controller = new AbortController();
    const query = new URLSearchParams({ limit: "50" });
    if (selection.key) query.set("key_id", selection.key);
    if (selection.cursor) query.set("cursor", selection.cursor);
    rustAdminFetch(`/api/admin/legacy-usage?${query}`, { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`Historical usage unavailable (${response.status})`);
        const data = await response.json();
        if (!data?.legacy_usage || !Array.isArray(data.legacy_usage.entries))
          throw new Error("Invalid historical usage report");
        setPage(data.legacy_usage as Page);
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Historical usage unavailable");
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false);
      });
    return () => controller.abort();
  }, [selection]);
  const navigate = (next: { key: string; cursor: string | null }) => {
    setLoading(true);
    setError("");
    setSelection(next);
  };
  return (
    <section className="mx-auto flex max-w-6xl flex-col gap-4 p-6">
      <PageTitle>Historical usage</PageTitle>
      <p>
        Cost ledger staged from the previous RedRouter. It is not yet included in current quotas,
        totals or exports.
      </p>
      {page?.available && (
        <form
          className="flex flex-wrap gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            navigate({ key: filter.trim(), cursor: null });
          }}
        >
          <FieldLabel>
            API key ID{" "}
            <TextInput value={filter} onChange={(event) => setFilter(event.target.value)} />
          </FieldLabel>
          <Button type="submit">Filter</Button>
        </form>
      )}
      {loading && <LoadingStatus>Loading historical usage…</LoadingStatus>}
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {!loading &&
        !error &&
        page &&
        (page.available ? (
          <>
            <div className="overflow-x-auto">
              <DataTable className="w-full text-left text-sm">
                <TableHeader>
                  <TableRow>
                    <TableHeading>Time</TableHeading>
                    <TableHeading>Key</TableHeading>
                    <TableHeading>Tenant</TableHeading>
                    <TableHeading>Provider / model</TableHeading>
                    <TableHeading>Tokens</TableHeading>
                    <TableHeading>Cost (USD)</TableHeading>
                    <TableHeading>Status</TableHeading>
                  </TableRow>
                </TableHeader>
                <tbody>
                  {page.entries.map((entry) => (
                    <TableRow key={entry.row_id}>
                      <TableCell>{entry.timestamp}</TableCell>
                      <TableCell>{entry.key_id}</TableCell>
                      <TableCell>{entry.tenant_id ?? "Unattributed"}</TableCell>
                      <TableCell>
                        {entry.provider} / {entry.model}
                      </TableCell>
                      <TableCell>
                        {entry.tokens_input} in / {entry.tokens_output} out /{" "}
                        {entry.tokens_reasoning} reasoning
                      </TableCell>
                      <TableCell>{entry.pricing_known ? `$${entry.amount_usd}` : "Unpriced"}</TableCell>
                      <TableCell>{entry.success ? "Success" : "Failed"}</TableCell>
                    </TableRow>
                  ))}
                </tbody>
              </DataTable>
            </div>
            {page.entries.length === 0 && <p>No historical usage found.</p>}
            <div className="flex gap-4">
              {selection.cursor && (
                <Button variant="secondary" type="button" onClick={() => navigate({ ...selection, cursor: null })}>
                  First page
                </Button>
              )}
              {page.next_cursor && (
                <Button variant="secondary"
                  type="button"
                  onClick={() => navigate({ ...selection, cursor: page.next_cursor })}
                >
                  Next page
                </Button>
              )}
            </div>
          </>
        ) : (
          <EmptyState>
            No legacy usage archive is available here. Importing historical usage requires
            standalone SQLite. For current requests, open Usage.
          </EmptyState>
        ))}
    </section>
  );
}
