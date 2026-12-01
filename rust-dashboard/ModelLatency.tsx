import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";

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
  if (current?.error) return <p className="text-error">{current.error}</p>;
  const entries = current?.entries;
  if (!entries) return <p>Loading latency stats…</p>;
  if (entries.length === 0) return <p className="text-sm">No latency samples in 24 hours.</p>;
  return (
    <div className="overflow-x-auto">
      <table className="w-full text-left text-sm">
        <caption className="text-left font-semibold">Latency by model (24 hours)</caption>
        <thead>
          <tr>
            <th>Provider / model</th>
            <th>Requests</th>
            <th>Success</th>
            <th>p50</th>
            <th>p95</th>
            <th>First chunk</th>
            <th>Tokens/s</th>
          </tr>
        </thead>
        <tbody>
          {entries.map((entry) => (
            <tr key={entry.key}>
              <td>
                {entry.provider} / {entry.model}
              </td>
              <td>{entry.totalRequests.toLocaleString()}</td>
              <td>{Math.round(entry.successRate * 1000) / 10}%</td>
              <td>{entry.p50LatencyMs.toLocaleString()} ms</td>
              <td>{entry.p95LatencyMs.toLocaleString()} ms</td>
              <td>{entry.avgTtftMs > 0 ? `${entry.avgTtftMs.toLocaleString()} ms` : "—"}</td>
              <td>{entry.avgTokensPerSecond > 0 ? entry.avgTokensPerSecond : "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
