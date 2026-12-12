import { useEffect, useMemo, useState } from "react";
import { Heatmap } from "@reddb-io/design-system/data/Heatmap";
import {
  Disclosure,
  DisclosureContent,
  DisclosureSummary,
  Feedback,
  LoadingStatus,
} from "./components";
import { rustAdminFetch } from "./api/browserClient";

const DAY_MS = 24 * 60 * 60 * 1_000;

function utcDate(unixMs: number): string {
  return new Date(unixMs).toISOString().slice(0, 10);
}

/** Days in a row up to today (UTC) with tokens (legacy computeActivityStreak). */
function activityStreak(activity: Record<string, number>, today: number): number {
  let streak = 0;
  while ((activity[utcDate(today - streak * DAY_MS)] ?? 0) > 0) streak += 1;
  return streak;
}

function calendarDate(day: string): Date {
  const [year, month, date] = day.split("-").map(Number);
  // The DS Heatmap aligns cells with the visitor's calendar. Preserve the API's UTC
  // day labels by putting the same calendar date into the local calendar.
  return new Date(year, month - 1, date);
}

function CalendarHeatmap({ days }: { days: Array<{ date: string; value: number }> }) {
  const end = calendarDate(days[days.length - 1].date);
  end.setDate(end.getDate() + 1);
  return (
    <div className="max-w-full overflow-x-auto">
      <Heatmap
        className="min-w-[640px]"
        data={days.map(({ date, value }) => ({ date: calendarDate(date), value }))}
        start={calendarDate(days[0].date)}
        end={end}
        label="Tokens per day over the last year (UTC)"
      />
    </div>
  );
}

/** Tokens per UTC day over the last year (legacy usage activity heatmap). */
export default function ActivityHeatmap({ keyId, until }: { keyId: string; until: number }) {
  const requestKey = `${keyId}|${until}`;
  const [result, setResult] = useState<{
    key: string;
    activity: Record<string, number> | null;
    error: string;
  } | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    const key = `${keyId}|${until}`;
    const query = new URLSearchParams({
      by: "day",
      from_unix_ms: String(until - 365 * DAY_MS),
      to_unix_ms: String(until),
    });
    if (keyId) query.set("key_id", keyId);
    rustAdminFetch(`/api/admin/usage/breakdown?${query}`, { signal: controller.signal })
      .then(async (response) => {
        if (!response.ok) throw new Error(`Activity unavailable (${response.status})`);
        const data = await response.json();
        const groups: unknown = data?.breakdown?.groups;
        if (!Array.isArray(groups)) throw new Error("Invalid activity");
        const activity: Record<string, number> = {};
        for (const group of groups as Array<Record<string, unknown>>) {
          if (typeof group.group === "string")
            activity[group.group] =
              Number(group.tokens_input ?? 0) + Number(group.tokens_output ?? 0);
        }
        setResult({ key, activity, error: "" });
      })
      .catch((cause) => {
        if (!controller.signal.aborted)
          setResult({
            key,
            activity: null,
            error: cause instanceof Error ? cause.message : "Activity unavailable",
          });
      });
    return () => controller.abort();
  }, [keyId, until]);

  const current = result?.key === requestKey ? result : null;
  const activity = current?.activity;
  const today = until - 1;
  const days = useMemo(
    () =>
      activity
        ? Array.from({ length: 365 }, (_, index) => {
            const date = utcDate(today - (364 - index) * DAY_MS);
            return { date, value: activity[date] ?? 0 };
          })
        : [],
    [activity, today]
  );
  if (current?.error) return <Feedback>{current.error}</Feedback>;
  if (!activity) return <LoadingStatus>Loading activity…</LoadingStatus>;
  const streak = activityStreak(activity, today);

  return (
    <div className="flex flex-col gap-[var(--reddb-spatial-gap-sm)]">
      <p className="text-sm">
        Tokens per day over the last year (UTC) · {streak} day{streak === 1 ? "" : "s"} in a row
      </p>
      <CalendarHeatmap days={days} />
      <Disclosure>
        <DisclosureSummary>Daily totals</DisclosureSummary>
        <DisclosureContent className="max-h-64 overflow-y-auto">
          <dl className="grid grid-cols-2 gap-[var(--reddb-spatial-gap-sm)] text-sm">
            {days
              .slice()
              .reverse()
              .map(({ date, value }) => (
                <div key={date} className="contents">
                  <dt>
                    <time dateTime={date}>{date}</time>
                  </dt>
                  <dd>{value.toLocaleString()} tokens</dd>
                </div>
              ))}
          </dl>
        </DisclosureContent>
      </Disclosure>
    </div>
  );
}
