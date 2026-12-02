// Bifrost sidecar eligibility for the relay `auto` backend: the provider
// plugin manifest entry `getProviderPluginManifestEntryForModel` finds for a
// model (a `provider/` prefix by id or alias, else the first provider listing
// the bare model) and its `sidecar.eligible` flag.
import { writeFileSync } from "node:fs";
const mod = await import(process.argv[2]);
const manifest = mod.generateProviderPluginManifest();
const providers = {};
const bare = {};
for (const entry of manifest.providers) {
  providers[entry.id] = entry.sidecar.eligible;
  for (const model of entry.models) {
    if (!(model.id in bare)) bare[model.id] = entry.id;
  }
}
// Aliases resolve through the same lookup the relay uses.
const aliases = {};
for (const entry of manifest.providers) {
  const alias = entry.alias;
  if (typeof alias === "string" && alias && !(alias in providers)) {
    const resolved = mod.getProviderPluginManifestEntry(alias);
    if (resolved) aliases[alias] = resolved.id;
  }
}
writeFileSync(process.argv[3], JSON.stringify({ providers, aliases, bare }));
const eligible = Object.values(providers).filter(Boolean).length;
console.log(Object.keys(providers).length, "providers,", eligible, "eligible,", Object.keys(bare).length, "models");
