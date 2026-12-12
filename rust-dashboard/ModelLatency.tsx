import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import {
  DataTable,
  LoadingStatus,
  TableCaption,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
} from "./components";


type Entry = {
  key: string;
  provider: string;
  model: string;
  totalRequests: number;
  successRate: number;
  p50LatencyMs: number;
  p95LatencyMs: number;
  avgTtftMs: number;
  avgTokensPerSecond: number;
};

function isEntries(value: unknown): value is Entry[] {
  return (
    Array.isArray(value) &&
    value.every(
      (entry) =>
        entry &&
        typeof entry === "object" &&
        typeof (entry as Record<string, unknown>).key === "string" &&
        typeof (entry as Record<string, unknown>).p50LatencyMs === "number"
    )
  );
}

/** Latency per provider and model over the last 24 hours (legacy model latency stats). */
export default function ModelLatency({ refresh }: { refresh: number }) {
  // The result of the latest refresh; an older one reads as loading.
  const [result, setResult] = useState<{
    refresh: number;
    entries: Entry[] | null;
    error: string;
  } | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    rustAdminFetch("/api/admin/usage/model-latency-stats", { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`Latency stats unavailable (${response.status})`);
        const data: unknown = await response.json();
        const entries = (data as { entries?: unknown } | null)?.entries;
        if (!isEntries(entries)) throw new Error("Invalid latency stats");
        setResult({ refresh, entries, error: "" });
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setResult({
            refresh,
            entries: null,
            error: cause instanceof Error ? cause.message : "Latency stats unavailable",
          });
      });
    return () => controller.abort();
  }, [refresh]);

  const current = result?.refresh === refresh ? result : null;
  if (current?.error) return <p className="text-feedback-danger-foreground">{current.error}</p>;
  const entries = current?.entries;
  if (!entries) return <LoadingStatus>Loading latency stats…</LoadingStatus>;
  if (entries.length === 0) return <p className="text-sm">No latency samples in 24 hours.</p>;
  return (
    <div className="overflow-x-auto">
      <DataTable className="w-full text-left text-sm">
        <TableCaption className="text-left font-semibold">Latency by model (24 hours)</TableCaption>
        <TableHeader>
          <TableRow>
            <TableHeading>Provider / model</TableHeading>
            <TableHeading>Requests</TableHeading>
            <TableHeading>Success</TableHeading>
            <TableHeading>p50</TableHeading>
            <TableHeading>p95</TableHeading>
            <TableHeading>First chunk</TableHeading>
            <TableHeading>Tokens/s</TableHeading>
          </TableRow>
        </TableHeader>
        <tbody>
          {entries.map((entry) => (
            <TableRow key={entry.key}>
              <TableCell>
                {entry.provider} / {entry.model}
              </TableCell>
              <TableCell>{entry.totalRequests.toLocaleString()}</TableCell>
              <TableCell>{Math.round(entry.successRate * 1000) / 10}%</TableCell>
              <TableCell>{entry.p50LatencyMs.toLocaleString()} ms</TableCell>
              <TableCell>{entry.p95LatencyMs.toLocaleString()} ms</TableCell>
              <TableCell>{entry.avgTtftMs > 0 ? `${entry.avgTtftMs.toLocaleString()} ms` : "—"}</TableCell>
              <TableCell>{entry.avgTokensPerSecond > 0 ? entry.avgTokensPerSecond : "—"}</TableCell>
            </TableRow>
          ))}
        </tbody>
      </DataTable>
    </div>
  );
}
