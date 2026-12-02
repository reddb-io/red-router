// Which provider aliases a compatible provider node can claim. The legacy
// `canonicalProviderForAlias` (src/lib/db/apiKeys/publishedModelLookup.ts)
// resolves an alias prefix to its canonical provider unless a provider node
// claims the prefix (`isPrefixClaimedByProviderNode`), and a reserved prefix
// (`isReservedProviderPrefix`) is never claimed. This lists every alias of the
// pinned permission snapshot (`legacy_model_aliases.json`) whose canonical
// provider differs from it and which is not reserved: only those prefixes can
// lose the canonical-provider rule to a node.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
const root = process.argv[2];
const { isReservedProviderPrefix } = await import(`${root}/src/shared/constants/reservedProviderPrefixes.ts`);
const { resolveProviderId } = await import(`${root}/src/shared/constants/providers.ts`);
const snapshot = JSON.parse(
  readFileSync(fileURLToPath(`${root}/rust/red-routerd/src/legacy_model_aliases.json`), "utf8")
);
const claimable = [];
// Snapshot entries the live registry resolves differently (reported only).
const drift = [];
for (const [alias, [canonical]] of Object.entries(snapshot.aliases)) {
  if (canonical === alias) continue;
  if (resolveProviderId(alias) !== canonical) drift.push(alias);
  if (!isReservedProviderPrefix(alias)) claimable.push(alias);
}
claimable.sort();
writeFileSync(process.argv[3], JSON.stringify({ claimable }, null, 2) + "\n");
console.log(claimable.length, "claimable aliases of", Object.keys(snapshot.aliases).length, "; drift:", drift.join(", ") || "none");
