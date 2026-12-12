// node scripts/legacy-oracle/run-oracle.mjs catalog-feature-flags
// Run the original TS gates with an in-memory override reader. A short-lived
// child process isolates the environment and never opens a user database.
import { writeFileSync } from "node:fs";
import { registerHooks } from "node:module";

const [base, output] = process.argv.slice(2);
const flagReader = `export const getFeatureFlagOverride = key => globalThis.fixtureFlags.get(key);`;
const unavailable = `export function getDbInstance() { throw new Error("unexpected database access"); }
export function finishModelCatalogWriteWithoutBackup() { throw new Error("unexpected database write"); }`;
registerHooks({
  resolve(specifier, context, next) {
    let code;
    if (specifier === "@/lib/db/featureFlags" || specifier === "./featureFlags") code = flagReader;
    if (context.parentURL?.endsWith("/db/ccDiscoveryAliases.ts") &&
        ["./core", "./models/modelCatalogWriteSignals"].includes(specifier)) code = unavailable;
    if (code) return { url: "data:text/javascript," + encodeURIComponent(code), shortCircuit: true };
    return next(specifier, context);
  },
});
globalThis.fixtureFlags = new Map();
const { FEATURE_FLAG_DEFINITIONS } = await import(`${base}/src/shared/constants/featureFlagDefinitions.ts`);
const gates = await import(`${base}/src/shared/utils/featureFlags.ts`);
const { getCcAliasGlobalState } = await import(`${base}/src/lib/db/ccDiscoveryAliases.ts`);
const { appendNoThinkingVariants } = await import(`${base}/open-sse/utils/noThinkingAlias.ts`);
const { appendCcDiscoveryAliases } = await import(`${base}/open-sse/utils/ccDiscoveryAliases.ts`);
const keys = new Set(["MODEL_CATALOG_INCLUDE_NAMES", "MODELS_CATALOG_PREFIX_MODE", "NO_THINKING_ALIAS_ENABLED",
  "OMNIROUTE_DISABLE_THINKING_LEVEL_VARIANTS", "EXPOSE_CC_DISCOVERY_ALIASES", "RADAR_ENABLED"]);
const definitions = FEATURE_FLAG_DEFINITIONS.filter(({ key }) => keys.has(key))
  .map(({descriptionI18nKey, ...definition}) => ({ ...definition, enumValues: definition.enumValues ?? null }));
if (definitions.length !== keys.size) throw new Error("missing TS feature flag definition");
const cases = [];
for (const { key, type } of definitions) {
  const pairs = type === "enum"
    ? [[null, null], [null, "alias"], ["canonical", "alias"], ["dual", "canonical"]]
    : [[null, null], [null, ""], [null, "true"], [null, "yes"], ["false", "1"], ["1", "false"],
       ["yes", "false"], ["", "true"], ["TRUE", "true"], [" false ", null]];
  for (const [db, env] of pairs) {
    globalThis.fixtureFlags.clear();
    if (db !== null) globalThis.fixtureFlags.set(key, db);
    if (env === null) delete process.env[key]; else process.env[key] = env;
    let { effectiveValue, source } = gates.resolveAllFeatureFlags().find(f => f.key === key);
    let enabled = gates.isFeatureFlagEnabled(key);
    if (key === "EXPOSE_CC_DISCOVERY_ALIASES") {
      ({ enabled, source } = getCcAliasGlobalState());
      effectiveValue = String(enabled);
    }
    cases.push({ key, db, env, effectiveValue, source, enabled });
  }
}
const rows = [
  {id:"claude/claude-opus-4-6", name:"Opus", owned_by:"claude"},
  {id:"cc/claude-opus-4-7", owned_by:"claude"},
  {id:"other/claude-sonnet-4-5", owned_by:"other"},
  {id:"other/claude-sonnet-4-5-high", owned_by:"other"},
  {id:"other/model", name:"Example", owned_by:"other"},
  {id:"no-think/other/model", owned_by:"other"},
  {id:"my/combo", owned_by:"combo"},
  {id:"auto/custom", owned_by:"combo"},
];
const noThinking = appendNoThinkingVariants(rows).slice(rows.length);
const mirrors = appendCcDiscoveryAliases(rows, () => true).slice(rows.length);
const { stripCcDiscoveryAlias } = await import(`${base}/open-sse/handlers/chatCore/ccDiscoveryAliasStrip.ts`);
const stripCases = [
  ["other/base", true], ["claude/", true], ["claude/claude-fable-5", true],
  ["claude/other/actual", true], ["claude/other/nested/model", true],
  ["claude/other/model-high", true], ["claude/other/model-high", false],
  ["claude/unknown/model", true], ["claude/other/model", false],
  ["claude/combo/company/plan", true], ["claude/combo/company/plan", false],
  ["claude/combo/unknown", true],
].map(([requested, enabled]) => {
  const result = stripCcDiscoveryAlias(requested, {
    isClaudeProviderModel: id => ["claude-fable-5", "other/actual"].includes(id),
    isKnownProviderPrefix: provider => provider === "other",
    hasCombo: combo => combo === "company/plan",
    aliasEnabledFor: () => enabled,
  });
  return {requested, enabled, ...result};
});
const { hasPayloadFreeEvidence } = await import(`${base}/src/shared/utils/payloadFreeEvidence.ts`);
const pricingCases = [
  {id:"m"}, {id:"m:free"}, {id:"m:free",isFree:false},
  {id:"m", pricing:{prompt:"0",completion:"0"}},
  {id:"m", pricing:{prompt:"0",completion:"0",request:"1"}},
  {id:"m", pricing:{input:0,output:0,threshold:25}},
  {id:"m", pricing:{input:0,output:0,audio:[{second:0.00001}]}},
  {id:"m", pricing:{is_free:false,input:0,output:0}},
  {id:"m", pricing:{isFree:true,input:1,output:2}},
  {id:"m", pricing:{input:"",output:0}},
  {id:"m", pricing:{input:"0.1",output:"0"}},
].map(entry => ({entry, free:hasPayloadFreeEvidence(entry)}));
writeFileSync(output, JSON.stringify({definitions, cases, rows, noThinking, mirrors, stripCases, pricingCases}) + "\n");
console.log(`catalog-feature-flags: ${definitions.length} definitions, ${cases.length} gate cases`);
