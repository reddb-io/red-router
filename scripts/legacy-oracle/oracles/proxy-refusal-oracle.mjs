import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

// Proxy set-aside: the refusal store (open-sse/utils/proxyRefusalMemory.ts),
// the pool pick with its eligible skip and ranking (src/lib/db/proxies/rotation.ts,
// eligibleMemberIndexes through pickFromCandidates, over a fake db), the latency
// pick (src/lib/db/proxyLatency.ts) and the webhook key mask
// (src/lib/proxyEvents/proxyTransitionBridge.ts).
const NOW = 1_700_000_000_000;
Date.now = () => NOW;
const root = process.argv[2];
const rootUrl = pathToFileURL(root).href.replace(/\/?$/, "/");
const at = (path) => new URL(path, rootUrl).href;
const read = (path) => readFileSync(`${root}/${path}`, "utf8");
// The rotation row reader has a return type object, so it is cut up to the next function.
// A function or statement ends at the first "\n}" at column 0 after its start.
const cutFn = (source, marker) => {
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`missing ${marker}`);
  const end = source.indexOf("\n}", start);
  return source.slice(start, end + 2);
};
const rotation = read("src/lib/db/proxies/rotation.ts");
const start = rotation.indexOf("function eligibleMemberIndexes");
const end = rotation.indexOf("\n}", rotation.indexOf("function pickFromCandidates")) + 2;
if (start < 0 || end < 2) throw new Error("rotation slice markers not found");
const latency = read("src/lib/db/proxyLatency.ts");
const bridge = read("src/lib/proxyEvents/proxyTransitionBridge.ts");
const formatting = read("src/shared/utils/formatting.ts");
const cache = resolve(process.cwd(), ".cache");
mkdirSync(cache, { recursive: true });
const slice = `
import { isIP } from "node:net";
import { hasProxyRefusals, isProxyAvoided, proxyEgressKey } from "${at("open-sse/utils/proxyRefusalMemory.ts")}";
type JsonRecord = Record<string, unknown>;
type ProxyRotationStrategy = string;
type ProxyScope = string;
const isProxySkipRecentlyFailedEnabled = () => true;
const isProxyPoolSharedEgressOrderEnabled = () => false;
const isEgressBucketedLockScope = (_provider: unknown) => false;
const getRecentEgressIpsForProxy = (..._args: unknown[]) => [] as string[];
export const signals = { unhealthy: new Set<string>(), random: 0, exhausted: 0 };
const getCachedProxyHealth = (url: string) => (signals.unhealthy.has(url) ? false : null);
const randomInt = (n: number) => signals.random % n;
const maybeEmitPoolExhausted = (_scope: string, candidates: unknown[], keyOf: (row: unknown) => string | null, avoided: (key: string | null) => boolean) => {
  if (candidates.length >= 1 && candidates.every((row) => avoided(keyOf(row)))) signals.exhausted += 1;
};
import { PROXY_ROTATION_STRATEGIES, DEFAULT_PROXY_ROTATION_STRATEGY } from "${at("src/lib/db/proxies/types.ts")}";
${cutFn(rotation, "export function normalizeRotationStrategy").replace(/^export /, "")}
${rotation.slice(rotation.indexOf("function getOrCreateRotationRow"), rotation.indexOf("function eligibleMemberIndexes"))}
${latency.slice(latency.indexOf("const PROXY_LATENCY_WINDOW_HOURS"), latency.indexOf(";", latency.indexOf("const PROXY_LATENCY_WINDOW_HOURS")) + 1)}
type LatencyLogRow = { proxy_host: string; proxy_port: number; avg_latency: number | null };
${cutFn(latency, "function buildLatencyMap")}
${cutFn(latency, "export function pickByLatency")}
${rotation.slice(start, end).replace(/^export /gm, "")}
export { pickFromCandidates, rankPoolCandidates };
${cutFn(formatting, "export function maskSegment")}
${cutFn(bridge, "function splitOnce")}
${cutFn(bridge, "export function maskEgressKey")}
`;
const target = resolve(cache, "proxy-refusal-slice.ts");
writeFileSync(target, slice);
const legacy = await import(pathToFileURL(target).href);
const memory = await import(at("open-sse/utils/proxyRefusalMemory.ts"));

// Egress keys of registry-shaped config objects.
const configs = [
  { type: "http", host: "127.0.0.1", port: 8080 },
  { type: "HTTP", host: "Proxy.Example.COM", port: 3128, username: "User", password: "pw" },
  { type: "https", host: "proxy.example.com", port: 443 },
  { type: "socks5", host: "socks.example.com", port: 1080, username: "a b@c:d", password: "x" },
  { type: "socks5", host: "::1", port: 1081 },
  { type: "http", host: "[2001:db8::1]", port: 8080, username: "u" },
  { type: "http", host: "proxy.example.com" },
  { type: "socks5", host: "proxy.example.com", port: "" },
  { type: "http", host: "proxy.example.com", port: 70000 },
  { type: "vercel", host: "relay.example.com", port: 443 },
  { type: "ftp", host: "proxy.example.com", port: 21 },
  { type: "http", host: "", port: 8080 },
  { type: "http", host: "proxy.example.com", port: 8080, username: "", password: "only-password" },
];
const egressKeys = configs.map((config) => [config, memory.proxyEgressKey(config)]);

// A replayed sequence of store operations with explicit clocks.
const K1 = "http://@a.example:8080";
const K2 = "socks5://user@b.example:1080";
const ops = [
  ["refusal", K1, "proxy_unreachable", 0],
  ["avoided", K1, null, 1],
  ["refusal", K1, "proxy_unreachable", 30_000],
  ["snapshot", K1, null, 30_000],
  ["avoided", K1, null, 60_000],
  ["refusal", K1, "proxy_unreachable", 60_000],
  ["refusal", K1, "proxy_unreachable", 180_000],
  ["refusal", K1, "proxy_unreachable", 420_000],
  ["refusal", K1, "proxy_unreachable", 900_001],
  ["snapshot", K1, null, 900_002],
  ["refusal", K1, "ip_quota_429", 900_003],
  ["snapshot", K1, null, 900_004],
  ["recovered", K1, "ip_quota_429", 900_005],
  ["snapshot", K1, null, 900_006],
  ["refusal", K1, "ip_quota_429", 900_007],
  ["served", K1, null, 900_008],
  ["avoided", K1, null, 900_009],
  ["snapshot", K1, null, 900_010],
  ["refusal", K2, "transport", 1_000_000],
  ["refusal", K2, "transport", 1_060_000],
  ["refusal", K2, "transport", 1_060_001],
  ["refusal", K2, "transport", 1_180_000],
  ["snapshot", K2, null, 1_180_000],
  ["avoided", K2, null, 1_299_999],
  ["avoided", K2, null, 1_300_000],
  // Past twice the cap after its end, the streak is forgotten.
  ["refusal", K2, "transport", 1_300_000 + 1_200_000],
  ["refusal", K2, "transport", 2_500_000 + 60_000],
  ["snapshot", K2, null, 2_560_000],
  ["refusal", K2, "slow", 2_560_001],
  ["snapshot", K2, null, 2_560_002],
  ["recovered", K2, "proxy_unreachable", 2_560_003],
  ["avoided", K2, null, 2_560_004],
];
memory.__resetProxyRefusalMemoryForTesting();
const opResults = ops.map(([op, key, kind, now]) => {
  if (op === "refusal") return memory.noteProxyRefusal(key, kind, now);
  if (op === "avoided") return memory.isProxyAvoided(key, now);
  if (op === "snapshot") return memory.snapshotProxySetAside(key, now);
  if (op === "recovered") return memory.noteProxyRecovered(key, kind, now) ?? null;
  if (op === "served") return memory.noteProxyServed(key) ?? null;
  throw new Error(op);
});

// Transport cross-evidence.
const evidence = [
  ["failure", K1, "api.example", 0],
  ["failure", K1, "api.example", 1_000],
  ["check", K1, "api.example", 1_500],
  ["failure", K1, "api.example", 2_000],
  ["check", K1, "api.example", 2_500],
  ["success", K1, "api.example", 3_000],
  ["check", K1, "api.example", 3_500],
  ["success", K2, "other.example", 4_000],
  ["check", K1, "api.example", 4_500],
  ["success", K2, "api.example", 5_000],
  ["check", K1, "api.example", 5_500],
  ["check", K2, "api.example", 5_600],
  ["check", K1, "api.example", 300_000],
  ["check", K1, "api.example", 301_001],
];
memory.__resetTransportEvidenceForTesting();
const evidenceResults = evidence.map(([op, key, destination, now]) => {
  if (op === "failure") return memory.recordTransportFailure(key, destination, now) ?? null;
  if (op === "success") return memory.recordTransportSuccess(destination, key, now) ?? null;
  return memory.hasTransportCrossEvidence(key, destination, now);
});

// Pool picks: members h0..hN on distinct ports, some set aside, some with a
// failed probe, some with a measured latency.
const member = (index) => ({ id: `p${index}`, type: "http", host: `h${index}.example`, port: 8000 + index, username: "", password: "" });
const probeUrl = (index) => `http://h${index}.example:${8000 + index}`;
const picks = [];
const strategies = ["round-robin", "random", "sticky", "latency"];
const sizes = [1, 2, 3, 4];
const avoidedSets = [[], [0], [1], [0, 1], [2], [0, 2], [0, 1, 2, 3]];
const unhealthySets = [[], [0], [1, 3]];
const latencySets = [{}, { 1: 50, 2: 20 }, { 0: 10 }];
let random = 0;
for (const strategy of strategies) {
  for (const size of sizes) {
    for (const avoided of avoidedSets) {
      for (const unhealthy of unhealthySets) {
        for (const latencies of strategy === "latency" ? latencySets : [{}]) {
          for (const [cursor, rotatedAgoMs] of strategy === "sticky" ? [[0, null], [5, 60_000], [2, 31 * 60_000]] : [[0, null], [5, null]]) {
            random = (random * 7 + 3) % 11;
            const members = Array.from({ length: size }, (_, index) => member(index));
            memory.__resetProxyRefusalMemoryForTesting();
            const set = avoided.filter((index) => index < size);
            for (const index of set) memory.noteProxyRefusal(memory.proxyEgressKey(members[index]), "proxy_unreachable", NOW - 1);
            legacy.signals.unhealthy = new Set(unhealthy.filter((index) => index < size).map(probeUrl));
            legacy.signals.random = random;
            legacy.signals.exhausted = 0;
            const writes = [];
            const row = { strategy, cursor, sticky_window_minutes: 30, rotated_at: rotatedAgoMs === null ? null : new Date(NOW - rotatedAgoMs).toISOString() };
            const latencyRows = Object.entries(latencies).filter(([index]) => Number(index) < size).map(([index, avg]) => ({ proxy_host: `h${index}.example`, proxy_port: 8000 + Number(index), avg_latency: avg }));
            const db = {
              prepare: (sql) => ({
                get: () => row,
                all: () => latencyRows,
                run: (...args) => writes.push(sql.includes("rotated_at = ?") ? ["rotated", args[0]] : ["cursor", args[0]]),
              }),
            };
            const picked = legacy.pickFromCandidates(db, "global", "__global__", members, null);
            // [strategy, size, cursor, rotatedAgoMs, avoided, unhealthy, [[member, latencyMs]], random, served, writes, exhausted]
            picks.push([strategy, size, cursor, rotatedAgoMs, set, unhealthy.filter((index) => index < size), latencyRows.map((row) => [row.proxy_port - 8000, row.avg_latency]), random, members.indexOf(picked), writes, legacy.signals.exhausted]);
          }
        }
      }
    }
  }
}

const masks = [K1, K2, "socks5://ab@cdef.example:1080", "http://@x:8080", "https://longusername@proxy.example.com:443"].map((key) => [key, legacy.maskEgressKey(key)]);

writeFileSync(process.argv[3], JSON.stringify({ egressKeys, ops, opResults, evidence, evidenceResults, picks, masks }));
console.log("ok", picks.length, "picks");
