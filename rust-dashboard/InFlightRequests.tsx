import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";

type Row = {
  tenant_id: string;
  provider_id: string;
  provider_name: string;
  model: string;
  count: number;
};

function isRows(value: unknown): value is Row[] {
  return (
    Array.isArray(value) &&
    value.every(
      (row) =>
        row &&
        typeof row === "object" &&
        typeof (row as Record<string, unknown>).model === "string" &&
        typeof (row as Record<string, unknown>).count === "number"
    )
  );
}

/** Upstream attempts in flight now (legacy usage stats active requests). */
export default function InFlightRequests({ refresh }: { refresh: number }) {
  // The result of the latest refresh; an older one reads as loading.
  const [result, setResult] = useState<{
    refresh: number;
    rows: Row[] | null;
    error: string;
  } | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    rustAdminFetch("/api/admin/request-log/in-flight", { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`In-flight requests unavailable (${response.status})`);
        const data: unknown = await response.json();
        const rows = (data as { activeRequests?: unknown } | null)?.activeRequests;
        if (!isRows(rows)) throw new Error("Invalid in-flight requests");
        setResult({ refresh, rows, error: "" });
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setResult({
            refresh,
            rows: null,
            error: cause instanceof Error ? cause.message : "In-flight requests unavailable",
          });
      });
    return () => controller.abort();
  }, [refresh]);

  const current = result?.refresh === refresh ? result : null;
  if (current?.error) return <p className="text-error">{current.error}</p>;
  const rows = current?.rows;
  if (!rows) return <p>Loading in-flight requests…</p>;
  if (rows.length === 0) return <p className="text-sm">No requests in flight.</p>;
  return (
    <div className="overflow-x-auto">
      <table className="w-full text-left text-sm">
        <caption className="text-left font-semibold">In flight now</caption>
        <thead>
          <tr>
            <th>Provider account</th>
            <th>Model</th>
            <th>Tenant</th>
            <th>Requests</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={`${row.tenant_id}|${row.provider_id}|${row.model}`}>
              <td>
                {row.provider_name}
                {row.provider_name !== row.provider_id && <small> ({row.provider_id})</small>}
              </td>
              <td>{row.model}</td>
              <td>{row.tenant_id}</td>
              <td>{row.count.toLocaleString()}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
