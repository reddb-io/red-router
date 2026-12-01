// decideFairShare (src/lib/quota/fairShare.ts) over a matrix of one- and
// two-dimension pools: policy, weight, absolute cap, this key's consumption,
// the pool total and the saturation signal around the 0.5 threshold.
import { writeFileSync } from "node:fs";
const m = await import(process.argv[2]);

const policies = ["hard", "soft", "burst", "bogus"];
const weights = [0, 50, 100];
const caps = [null, { capValue: 30, capUnit: "requests" }, { capValue: 30, capUnit: "tokens" }];
const consumedValues = [0, 25, 30, 60, 100];
const totals = [0, 99, 100];
const saturations = [0, 0.49, 0.5];

const dim = (unit, window, limit, consumedTotal, globalUsedPercent) => ({
  key: { poolId: "pool-1", unit, window },
  limit,
  consumedTotal,
  globalUsedPercent,
});

const single = [];
const cases = [];
for (const policy of policies)
  for (const weight of weights)
    for (const cap of caps)
      for (const consumed of consumedValues)
        for (const total of totals)
          for (const saturation of saturations) {
            const input = {
              dimensions: [dim("requests", "hourly", 100, total, saturation)],
              allocation: { weight, policy, ...(cap ?? {}) },
              consumedByThisKey: { "pool-1:requests:hourly": consumed },
              saturationThreshold: 0.5,
            };
            const d = m.decideFairShare(input);
            // Compact row: policy, weight, capValue, capUnit, consumed, total,
            // saturation, kind, reason, penalized.
            single.push([policy, weight, cap?.capValue ?? null, cap?.capUnit ?? null, consumed, total, saturation, d.kind, d.reason, d.penalized === true]);
          }

// Two dimensions: the first one that blocks decides; a soft overage on either
// dimension penalises.
for (const policy of policies)
  for (const [first, second] of [
    [0, 0],
    [60, 0],
    [0, 60],
    [60, 60],
    [200, 0],
  ])
    for (const saturation of [0, 0.7]) {
      const input = {
        dimensions: [
          dim("tokens", "5h", 1000, first * 10, saturation),
          dim("percent", "weekly", 100, Math.min(first, 99), saturation),
        ],
        allocation: { weight: 50, policy },
        consumedByThisKey: { "pool-1:tokens:5h": first * 10, "pool-1:percent:weekly": second },
        saturationThreshold: 0.5,
      };
      cases.push({ input, decision: m.decideFairShare(input) });
    }

cases.push({
  input: { dimensions: [], allocation: { weight: 0, policy: "hard" }, consumedByThisKey: {}, saturationThreshold: 0.5 },
  decision: m.decideFairShare({ dimensions: [], allocation: { weight: 0, policy: "hard" }, consumedByThisKey: {}, saturationThreshold: 0.5 }),
});

writeFileSync(process.argv[3], JSON.stringify({ single, cases }));
console.log("ok", single.length, cases.length);
