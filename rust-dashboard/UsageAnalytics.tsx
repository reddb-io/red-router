import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import {
  DataTable,
  EmptyState,
  LoadingStatus,
  Meter,
  SectionTitle,
  TableCell,
  TableHeader,
  TableHeading,
  TableRow,
} from "./components";


type Tier = {
  serviceTier: string;
  savings: number;
  requests: number;
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
  cost: number;
};
type Weekday = { day: string; avgTokens: number; totalTokens: number };
type Analytics = {
  summary: { totalRequests: number; fastRequestSharePct: number };
  byServiceTier: Tier[];
  weeklyPattern: Weekday[];
  weeklyCounts: number[];
};

const TIER_LABELS: Record<string, string> = {
  priority: "Priority (fast)",
  flex: "Flex",
  standard: "Standard",
};

function isAnalytics(value: unknown): value is Analytics {
  if (!value || typeof value !== "object") return false;
  const record = value as Record<string, unknown>;
  return (
    Array.isArray(record.byServiceTier) &&
    Array.isArray(record.weeklyPattern) &&
    Array.isArray(record.weeklyCounts) &&
    typeof (record.summary as Record<string, unknown> | undefined)?.totalRequests === "number"
  );
}

/** Service tiers and the weekly pattern of the last 30 days (legacy usage analytics). */
export default function UsageAnalytics({ keyId, until }: { keyId: string; until: number }) {
  const requestKey = `${keyId}|${until}`;
  const [result, setResult] = useState<{
    key: string;
    analytics: Analytics | null;
    error: string;
  } | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    const key = `${keyId}|${until}`;
    const query = new URLSearchParams({
      startDate: new Date(until - 30 * 24 * 60 * 60 * 1_000).toISOString(),
      endDate: new Date(until - 1).toISOString(),
    });
    if (keyId) query.set("apiKeyIds", keyId);
    rustAdminFetch(`/api/admin/usage/analytics?${query}`, { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`Usage analytics unavailable (${response.status})`);
        const data: unknown = await response.json();
        if (!isAnalytics(data)) throw new Error("Invalid usage analytics");
        setResult({ key, analytics: data, error: "" });
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setResult({
            key,
            analytics: null,
            error: cause instanceof Error ? cause.message : "Usage analytics unavailable",
          });
      });
    return () => controller.abort();
  }, [keyId, until]);

  const current = result?.key === requestKey ? result : null;
  if (current?.error) return <p className="text-feedback-danger-foreground">{current.error}</p>;
  const analytics = current?.analytics;
  if (!analytics) return <LoadingStatus>Loading usage analytics…</LoadingStatus>;
  const maxAverage = Math.max(...analytics.weeklyPattern.map((day) => day.avgTokens), 1);

  return (
    <div className="grid gap-4 sm:grid-cols-2">
      <div className="flex flex-col gap-2">
        <SectionTitle>Service tiers</SectionTitle>
        {analytics.byServiceTier.length === 0 ? (
          <EmptyState>No usage in this period.</EmptyState>
        ) : (
          <>
            <DataTable className="w-full text-left text-sm">
              <TableHeader>
                <TableRow>
                  <TableHeading>Tier</TableHeading>
                  <TableHeading>Requests</TableHeading>
                  <TableHeading>Tokens</TableHeading>
                  <TableHeading>Spend</TableHeading>
                  <TableHeading>Flex savings</TableHeading>
                </TableRow>
              </TableHeader>
              <tbody>
                {analytics.byServiceTier.map((tier) => (
                  <TableRow key={tier.serviceTier}>
                    <TableCell>{TIER_LABELS[tier.serviceTier] ?? tier.serviceTier}</TableCell>
                    <TableCell>{tier.requests.toLocaleString()}</TableCell>
                    <TableCell>{tier.totalTokens.toLocaleString()}</TableCell>
                    <TableCell>${tier.cost.toFixed(6)}</TableCell>
                    <TableCell>{tier.serviceTier === "flex" ? `$${tier.savings.toFixed(6)}` : "—"}</TableCell>
                  </TableRow>
                ))}
              </tbody>
            </DataTable>
            <p className="text-sm">
              Fast share of requests: {analytics.summary.fastRequestSharePct}%
            </p>
          </>
        )}
      </div>
      <div className="flex flex-col gap-2">
        <SectionTitle>Weekly pattern (UTC)</SectionTitle>
        <ul className="flex flex-col gap-1 text-sm">
          {analytics.weeklyPattern.map((day, index) => (
            <li key={day.day} className="flex items-center gap-2">
              <span className="w-10">{day.day}</span>
              <div className="min-w-0 flex-1">
                <Meter label={day.day + " average tokens"} value={day.avgTokens} max={maxAverage} />
              </div>
              <span>
                {day.avgTokens.toLocaleString()} avg ·{" "}
                {(analytics.weeklyCounts[index] ?? 0).toLocaleString()} requests
              </span>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
