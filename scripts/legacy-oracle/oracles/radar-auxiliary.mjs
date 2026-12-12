// Node >=24. Evaluate only the pure TS schemas and read projections, with no
// server, database, network, account or private signing material.
// node scripts/legacy-oracle/run-oracle.mjs radar-auxiliary
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { pathToFileURL } from "node:url";

const checkout = new URL("../../../", import.meta.url);
const root = process.argv[2] ? new URL(process.argv[2] + "/") : checkout;
const output = process.argv[3] ? pathToFileURL(process.argv[3]) :
  new URL("rust/red-routerd/src/radar_auxiliary_oracle.json", checkout);
const load = (name) => readFileSync(new URL("src/lib/radar/" + name + ".ts", root), "utf8");
const js = (source) => "data:text/javascript;base64," + Buffer.from(stripTypeScriptTypes(source)).toString("base64");
const zod = import.meta.resolve("zod");
const schema = (file) => load(file).replace('from "zod"', "from " + JSON.stringify(zod));
const referrals = js(schema("referralsFeedSchema").replace('from "./feedSchema"',
  "from " + JSON.stringify(js(schema("feedSchema")))));
const offers = js(schema("offersFeedSchema"));
const intel = js(schema("intelFeedSchema"));
const index = load("index");
const start = index.indexOf("const EMPTY_REFERRALS");
const end = index.indexOf("export { applyFeed", start);
assert(start !== -1 && end > start);
const projections = await import(js([
  'import { RadarReferralsFeedSchema } from "' + referrals + '";',
  'import { RadarOffersFeedSchema, filterActiveRadarOffers } from "' + offers + '";',
  'import { RadarIntelFeedSchema } from "' + intel + '";',
  index.slice(start, end),
].join("\n")));
const schemas = {
  referrals: (await import(referrals)).RadarReferralsFeedSchema,
  offers: (await import(offers)).RadarOffersFeedSchema,
  intel: (await import(intel)).RadarIntelFeedSchema,
};

const generatedAt = "2026-04-12T03:04:05.000Z";
const fetchedAt = "2026-04-12T12:15:00.000Z";
const now = "2026-04-13T00:00:00.000Z";
const version = "2026.04.12.10";
const provider = "test-provider";
const ref = {
  provider, url: "https://example.invalid/ref", kind: "fixo", validUntil: null,
  requiredAction: null, isDefault: true, unexpected: "discard",
};
const partner = {
  id: "partner-credit", provider, partner: true, title: { en: "Credits", pt: "Créditos" },
  description: { en: "For new accounts" }, conditions: { en: "Once" },
  validUntil: null, url: "https://example.invalid/offer",
  benefit: { kind: "credit", amountMinor: 501, currency: "BRL" },
  publicBenefit: { kind: "credit", amountMinor: 500, currency: "BRL" },
};
const official = { ...partner, id: "official", partner: false, publicBenefit: null,
  benefit: { kind: "trial_days", days: 30 }, validUntil: now };
const percent = { ...partner, id: "percent", benefit: { kind: "percent_off", basisPoints: 10000 },
  publicBenefit: { kind: "percent_off", basisPoints: 9999 }, validUntil: "2026-04-13T00:00:01Z" };
const samples = {
  referrals: { feed: "omniroute-radar-referrals", schemaVersion: 1, generatedAt,
    referrals: { fixed: [ref], campaigns: [{ ...ref, kind: "campanha", isDefault: false }] } },
  offers: { feed: "omniroute-radar-offers", schemaVersion: 1, generatedAt,
    version, tier: "live", count: 3, offers: [partner, official, percent] },
  intel: { feed: "omniroute-radar-intel", schemaVersion: 1, generatedAt, version, tier: "live",
    methodology: { kind: "elo", initialRating: 1000, kFactor: 32 },
    rankings: [{ rank: 1, provider, modelId: "Test-2.1:preview/free", category: "coding",
      rating: 1012, matches: 9, wins: 5, losses: 3, draws: 1 }],
    catalog: { currentVersion: version, previousVersion: null, currentGeneratedAt: generatedAt,
      ageDays: 1, freshness: "fresh", providers: { current: 4, added: 0, removed: 0 },
      models: { current: 19, added: 1, removed: 0 }, trend: "growing" } },
};
const expected = {};
for (const [name, sample] of Object.entries(samples)) {
  assert(schemas[name].safeParse(sample).success);
  const deps = { getFlag: () => true, now: () => new Date(now), getCache: () => ({
    payload: JSON.stringify(sample), tier: "live", fetchedAt, version, generatedAt,
    supporterIdentity: "radar:" + "0".repeat(64),
  }) };
  expected[name] = projections["getRadar" + name[0].toUpperCase() + name.slice(1)](deps);
}
expected.referrals.tier = "live"; // added by GET /api/radar/referrals

const mutations = [
  ["referrals", "referrals.fixed.0.url", "http://example.invalid/"],
  ["referrals", "referrals.fixed.0.kind", "fixed"],
  ["referrals", "referrals.campaigns", null],
  ["referrals", "generatedAt", "2026-12-32T00:00:00Z"],
  ["offers", "version", "2026.4.2.1"],
  ["offers", "count", 4],
  ["offers", "offers.0.benefit.amountMinor", 500],
  ["offers", "offers.0.publicBenefit.currency", "USD"],
  ["offers", "offers.0.title.pt", ""],
  ["offers", "offers.0.url", "https://user@example.invalid/"],
  ["offers", "offers.0.extra", true],
  ["offers", "offers.1.benefit.days", 3651],
  ["offers", "offers.2.benefit.basisPoints", 10001],
  ["offers", "offers.2.partner", false],
  ["intel", "methodology.kFactor", 16],
  ["intel", "rankings.0.matches", 10],
  ["intel", "rankings.0.rank", 0],
  ["intel", "rankings.0.provider", "CAPS"],
  ["intel", "rankings.0.modelId", "a b"],
  ["intel", "rankings.0.extra", 1],
  ["intel", "catalog.providers.current", -1],
  ["intel", "catalog.trend", "unknown"],
  ["intel", "catalog.previousVersion", "2026.04.11.8"],
  ["intel", "tier", "community"],
].map(([name, path, value]) => {
  const input = structuredClone(samples[name]);
  const parts = path.split(".");
  const field = parts.pop();
  parts.reduce((item, part) => item[part], input)[field] = value;
  return { name, path: "/" + path.replaceAll(".", "/"), value, valid: schemas[name].safeParse(input).success };
});
writeFileSync(output, JSON.stringify({ fetchedAt, now, samples, expected, mutations }, null, 2) + "\n");
