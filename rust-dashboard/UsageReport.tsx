import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import ActivityHeatmap from "./ActivityHeatmap";
import UsageAnalytics from "./UsageAnalytics";
import {
  Button,
  DataTable,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SelectField,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
  TextInput,
} from "./components";


type Entry = {
  event_id: string;
  key_id: string;
  key_name: string;
  tenant_id: string;
  provider: string;
  model: string;
  usage_kind: string;
  search_units: number;
  tokens_input: number;
  tokens_output: number;
  tokens_reasoning: number;
  amount_microusd: number;
  pricing_known: boolean;
  created_at_unix_ms: number;
};
type Report = {
  request_count: number;
  priced_request_count: number;
  tokens_input: number;
  tokens_output: number;
  tokens_reasoning: number;
  search_units: number;
  amount_microusd: number;
  pending_request_count: number;
  next_cursor: string | null;
  entries: Entry[];
};

type BreakdownBy = "model" | "provider" | "key" | "day";
type BreakdownGroup = {
  group: string;
  label: string;
  request_count: number;
  priced_request_count: number;
  tokens_input: number;
  tokens_output: number;
  tokens_reasoning: number;
  search_units: number;
  amount_microusd: number;
};

function UsageBreakdown({ keyId, until }: { keyId: string; until: number }) {
  const [by, setBy] = useState<BreakdownBy>("model");
  // The result of the latest query; one for other parameters reads as loading.
  const [result, setResult] = useState<{
    key: string;
    groups: BreakdownGroup[] | null;
    error: string;
  } | null>(null);
  const requestKey = `${by}|${keyId}|${until}`;

  useEffect(() => {
    const controller = new AbortController();
    const key = `${by}|${keyId}|${until}`;
    const query = new URLSearchParams({
      by,
      from_unix_ms: String(until - 30 * 24 * 60 * 60 * 1_000),
      to_unix_ms: String(until),
    });
    if (keyId) query.set("key_id", keyId);
    rustAdminFetch(`/api/admin/usage/breakdown?${query}`, { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`Usage breakdown unavailable (${response.status})`);
        const data = await response.json();
        if (!Array.isArray(data?.breakdown?.groups)) throw new Error("Invalid usage breakdown");
        setResult({ key, groups: data.breakdown.groups as BreakdownGroup[], error: "" });
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setResult({
            key,
            groups: null,
            error: cause instanceof Error ? cause.message : "Usage breakdown unavailable",
          });
      });
    return () => controller.abort();
  }, [by, keyId, until]);
  const current = result?.key === requestKey ? result : null;
  const groups = current?.groups ?? null;
  const error = current?.error ?? "";

  return (
    <div className="flex flex-col gap-2">
      <FieldLabel>
        Breakdown by{" "}
        <SelectField
          value={by}
          onChange={(event) => setBy(event.target.value as BreakdownBy)}
        >
          <option value="model">Model</option>
          <option value="provider">Provider</option>
          <option value="key">API key</option>
          <option value="day">Day (UTC)</option>
        </SelectField>
      </FieldLabel>
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {!error && !groups && <LoadingStatus>Loading breakdown…</LoadingStatus>}
      {groups && groups.length === 0 && <p>No usage in this period.</p>}
      {groups && groups.length > 0 && (
        <div className="overflow-x-auto">
          <DataTable className="w-full text-left text-sm">
            <TableHeader>
              <TableRow>
                <TableHeading>{by === "day" ? "Day" : by === "key" ? "API key" : by === "provider" ? "Provider" : "Model"}</TableHeading>
                <TableHeading>Requests</TableHeading>
                <TableHeading>Input tokens</TableHeading>
                <TableHeading>Output tokens</TableHeading>
                <TableHeading>Spend</TableHeading>
              </TableRow>
            </TableHeader>
            <tbody>
              {groups.map((group) => (
                <TableRow key={group.group}>
                  <TableCell>
                    {group.label}
                    {group.label !== group.group && <small> ({group.group})</small>}
                  </TableCell>
                  <TableCell>
                    {group.request_count.toLocaleString()}
                    {group.priced_request_count < group.request_count && (
                      <small> ({group.priced_request_count.toLocaleString()} priced)</small>
                    )}
                  </TableCell>
                  <TableCell>{group.tokens_input.toLocaleString()}</TableCell>
                  <TableCell>{group.tokens_output.toLocaleString()}</TableCell>
                  <TableCell>{money(group.amount_microusd)}</TableCell>
                </TableRow>
              ))}
            </tbody>
          </DataTable>
        </div>
      )}
    </div>
  );
}

/** The unit a non-token ledger row counts in its `search_units` column. */
const UNIT_LABELS: Record<string, string> = {
  rerank: "search units",
  image: "images",
  speech: "characters",
  transcription: "audio seconds",
  video: "video seconds",
};

function money(micros: number): string {
  return Number.isSafeInteger(micros)
    ? `$${(micros / 1_000_000).toFixed(6)}`
    : "Amount unavailable";
}

export default function UsageReport() {
  const [until] = useState(() => Date.now() + 1_000);
  const [filter, setFilter] = useState("");
  const [selection, setSelection] = useState<{ keyId: string; cursor: string | null }>({
    keyId: "",
    cursor: null,
  });
  const [report, setReport] = useState<Report | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    const controller = new AbortController();
    const query = new URLSearchParams({
      from_unix_ms: String(until - 30 * 24 * 60 * 60 * 1_000),
      to_unix_ms: String(until),
      limit: "50",
    });
    if (selection.keyId) query.set("key_id", selection.keyId);
    if (selection.cursor) query.set("cursor", selection.cursor);
    rustAdminFetch(`/api/admin/usage?${query}`, { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`Usage report unavailable (${response.status})`);
        const data = await response.json();
        if (!data?.usage || !Array.isArray(data.usage.entries))
          throw new Error("Invalid usage report");
        setReport(data.usage as Report);
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setError(cause instanceof Error ? cause.message : "Usage report unavailable");
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false);
      });
    return () => controller.abort();
  }, [selection, until]);

  const navigate = (next: { keyId: string; cursor: string | null }) => {
    setLoading(true);
    setError("");
    setSelection(next);
  };

  return (
    <section className="mx-auto flex max-w-6xl flex-col gap-4 p-6">
      <PageTitle>Usage report</PageTitle>
      <p>Last 30 days · UTC · amounts exclude requests without known pricing.</p>
      <form
        className="flex flex-wrap gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          navigate({ keyId: filter.trim(), cursor: null });
        }}
      >
        <FieldLabel>
          API key ID{" "}
          <TextInput
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
          />
        </FieldLabel>
        <Button type="submit">
          Filter
        </Button>
      </form>
      {loading && <LoadingStatus>Loading usage…</LoadingStatus>}
      {error && (
        <Feedback as="p" role="alert">
          {error}
        </Feedback>
      )}
      {!loading && !error && report && (
        <>
          <div className="grid gap-3 sm:grid-cols-3">
            <p>
              Requests: {report.request_count.toLocaleString()} (
              {report.priced_request_count.toLocaleString()} priced)
            </p>
            <p>Spend: {money(report.amount_microusd)}</p>
            <p>Pending reservations: {report.pending_request_count.toLocaleString()}</p>
            <p>Input tokens: {report.tokens_input.toLocaleString()}</p>
            <p>
              Output tokens: {report.tokens_output.toLocaleString()} · Reasoning:{" "}
              {report.tokens_reasoning.toLocaleString()}
            </p>
            <p>Rerank search units: {report.search_units.toLocaleString()}</p>
          </div>
          <UsageBreakdown keyId={selection.keyId} until={until} />
          <UsageAnalytics keyId={selection.keyId} until={until} />
          <ActivityHeatmap keyId={selection.keyId} until={until} />
          <div className="overflow-x-auto">
            <DataTable className="w-full text-left text-sm">
              <TableHeader>
                <TableRow>
                  <TableHeading>Time (UTC)</TableHeading>
                  <TableHeading>Key</TableHeading>
                  <TableHeading>Tenant</TableHeading>
                  <TableHeading>Provider / model</TableHeading>
                  <TableHeading>Usage</TableHeading>
                  <TableHeading>Spend</TableHeading>
                </TableRow>
              </TableHeader>
              <tbody>
                {report.entries.map((entry) => (
                  <TableRow key={entry.event_id}>
                    <TableCell>{new Date(entry.created_at_unix_ms).toISOString()}</TableCell>
                    <TableCell>
                      {entry.key_name} ({entry.key_id})
                    </TableCell>
                    <TableCell>{entry.tenant_id}</TableCell>
                    <TableCell>
                      {entry.provider} / {entry.model}
                    </TableCell>
                    <TableCell>
                      {UNIT_LABELS[entry.usage_kind]
                        ? `${entry.search_units.toLocaleString()} ${UNIT_LABELS[entry.usage_kind]}`
                        : `${entry.tokens_input.toLocaleString()} in / ${entry.tokens_output.toLocaleString()} out / ${entry.tokens_reasoning.toLocaleString()} reasoning`}
                    </TableCell>
                    <TableCell>{entry.pricing_known ? money(entry.amount_microusd) : "Unpriced"}</TableCell>
                  </TableRow>
                ))}
              </tbody>
            </DataTable>
          </div>
          {report.entries.length === 0 && <p>No usage in this period.</p>}
          <div className="flex gap-4">
            {selection.cursor && (
              <Button variant="secondary" type="button" onClick={() => navigate({ ...selection, cursor: null })}>
                First page
              </Button>
            )}
            {report.next_cursor && (
              <Button variant="secondary"
                type="button"
                onClick={() => navigate({ ...selection, cursor: report.next_cursor })}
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
