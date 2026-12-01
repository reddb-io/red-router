// Time-aware quota windows (src/lib/quota/schedules.ts): which window is open
// at a given instant, in which zone, the Retry-After hint, and the reserve
// floors. The runner sets TZ=UTC, so "server local time" is UTC here.
import { writeFileSync } from "node:fs";
const m = await import(process.argv[2]);

const base = {
  enabled: true,
  reserves: [],
  budgetWindow: "daily",
  priority: 0,
};
const sched = (id, fields) => ({ ...base, id, poolId: "pool-1", ...fields });

const scheduleSets = {
  none: [],
  weekdays: [sched("a", { days: [1, 2, 3, 4, 5], startMinute: 540, endMinute: 1080, mode: "allow" })],
  night_wrap: [sched("a", { days: [5], startMinute: 1320, endMinute: 120, mode: "allow" })],
  sao_paulo: [
    sched("a", { days: [1, 2, 3, 4, 5], startMinute: 480, endMinute: 1200, mode: "allow", timezone: "America/Sao_Paulo" }),
  ],
  tokyo_blackout: [sched("b", { days: [0, 6], startMinute: 0, endMinute: 1440, mode: "block", timezone: "Asia/Tokyo" })],
  allow_with_hole: [
    sched("a", { days: [0, 1, 2, 3, 4, 5, 6], startMinute: 0, endMinute: 1440, mode: "allow" }),
    sched("b", { days: [3], startMinute: 720, endMinute: 780, mode: "block", priority: 5 }),
  ],
  priorities: [
    sched("b", { days: [1, 2, 3, 4, 5], startMinute: 0, endMinute: 1440, mode: "allow", priority: 1, budgetValue: 10, budgetUnit: "requests" }),
    sched("a", { days: [1, 2, 3, 4, 5], startMinute: 600, endMinute: 900, mode: "allow", priority: 1 }),
    sched("c", { days: [1, 2, 3, 4, 5], startMinute: 600, endMinute: 900, mode: "allow", priority: 7 }),
  ],
  disabled: [sched("a", { days: [1], startMinute: 0, endMinute: 60, mode: "allow", enabled: false })],
  bad_zone: [sched("a", { days: [1, 2, 3, 4, 5], startMinute: 540, endMinute: 1080, mode: "allow", timezone: "Mars/Olympus" })],
  empty_days: [sched("a", { days: [], startMinute: 0, endMinute: 1440, mode: "allow" })],
  la_evening: [sched("a", { days: [2, 4], startMinute: 1140, endMinute: 1380, mode: "allow", timezone: "America/Los_Angeles" })],
};

// 2026-03-02 is a Monday. Instants cover weekdays, weekends, midnight wraps
// and both sides of the US DST change (2026-03-08).
const instants = [];
for (let day = 0; day < 9; day++)
  for (const minute of [0, 59, 60, 119, 120, 479, 480, 540, 719, 720, 779, 780, 1079, 1080, 1139, 1200, 1319, 1320, 1439])
    instants.push(Date.UTC(2026, 2, 2 + day, 0, minute, 17));

const cases = [];
for (const [name, schedules] of Object.entries(scheduleSets))
  for (const nowMs of instants) {
    const verdict = m.resolveActiveSchedule(schedules, nowMs);
    cases.push({
      set: name,
      nowMs,
      kind: verdict.kind,
      reason: verdict.reason ?? null,
      schedule: verdict.schedule?.id ?? null,
      retryAfterSeconds: verdict.retryAfterSeconds ?? null,
      active: schedules.map((s) => m.isScheduleActive(s, nowMs)),
    });
  }

const zones = [null, "UTC", "America/Sao_Paulo", "Asia/Tokyo", "America/Los_Angeles", "Asia/Kolkata", "Europe/London", "Mars/Olympus", ""];
const local = [];
for (const timezone of zones)
  for (const nowMs of instants.filter((_, i) => i % 7 === 0)) {
    const { day, minute } = m.localDayAndMinute(nowMs, timezone);
    local.push([timezone, nowMs, day, minute]);
  }

const reserveSets = [
  [],
  [{ window: "weekly", percent: 30 }],
  [{ window: "any", percent: 10 }],
  [{ window: "5h", percent: 12.5 }, { window: "weekly", percent: 30 }],
  [{ window: "monthly", percent: 0 }],
  [{ window: "daily", percent: 100 }],
];
const saturations = [{}, { "5h": 0.5 }, { weekly: 0.71 }, { weekly: 0.7, "5h": 0.875 }, { "5h": 0.88, weekly: 0.2, monthly: 1 }, { daily: 0 }];
const reserves = [];
for (const rules of reserveSets)
  for (const saturation of saturations) {
    const failing = m.failingReserve(sched("r", { days: [1], startMinute: 0, endMinute: 60, mode: "allow", reserves: rules }), saturation);
    reserves.push({ rules, saturation, failing });
  }

writeFileSync(process.argv[3], JSON.stringify({ scheduleSets, cases, local, reserves }));
console.log("ok", cases.length, local.length, reserves.length);
