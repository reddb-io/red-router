import { rustAdminJson, rustManagementJson } from "./browserClient";

const FLAGS = "/api/settings/feature-flags";
const SETTINGS = "/api/admin/global-settings";
const stale = "This setting changed in another session. Refresh and review it before saving.";

export type FlagSource = "db" | "env" | "default";
export interface FeatureFlag {
  key: string;
  label: string;
  description: string;
  type: "boolean" | "enum";
  enumValues: string[] | null;
  defaultValue: string;
  effectiveValue: string;
  source: FlagSource;
  requiresRestart: boolean;
}

export interface Visibility {
  hide_paid_models: boolean;
  hide_auto_combos: boolean;
  blocked_providers: string[];
}

export type AliasValue = "on" | "off" | null;
export interface AliasSettings {
  provider: AliasValue;
  models: Record<string, Exclude<AliasValue, null>>;
}

export interface DiscoveryMetrics {
  aliasRequests: number;
  discoveryHits: number;
  byModel: Record<string, number>;
}

const record = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);
const strings = (value: unknown): value is string[] =>
  Array.isArray(value) && value.every((v) => typeof v === "string");
const source = (value: unknown): value is FlagSource =>
  value === "db" || value === "env" || value === "default";
const alias = (value: unknown) => value === "on" || value === "off";
const put = (body: unknown) => ({
  method: "PUT",
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(body),
});

function flag(value: unknown): value is FeatureFlag {
  return (
    record(value) &&
    ["key", "label", "description", "defaultValue", "effectiveValue"].every(
      (key) => typeof value[key] === "string"
    ) &&
    source(value.source) &&
    typeof value.requiresRestart === "boolean" &&
    (value.type === "boolean" ||
      (value.type === "enum" && strings(value.enumValues) && value.enumValues.length > 0))
  );
}

export async function readFlags(signal?: AbortSignal): Promise<FeatureFlag[]> {
  const data = await rustManagementJson(FLAGS, { signal });
  if (!record(data) || !Array.isArray(data.flags) || !data.flags.every(flag)) {
    throw new Error("Invalid feature flag response.");
  }
  return data.flags;
}

export async function readSettings(signal?: AbortSignal) {
  const data = await rustAdminJson(SETTINGS, { signal });
  if (!record(data) || !record(data.global_settings)) throw new Error("Invalid global settings.");
  // Keep only the catalog fields. Other admin settings may contain sensitive values.
  const {
    hide_paid_models = false,
    hide_auto_combos = false,
    blocked_providers = [],
    feature_flags = {},
    cc_discovery_aliases = {},
  } = data.global_settings;
  if (
    typeof hide_paid_models !== "boolean" ||
    typeof hide_auto_combos !== "boolean" ||
    !strings(blocked_providers) ||
    !record(feature_flags) ||
    !Object.values(feature_flags).every((v) => typeof v === "string") ||
    !record(cc_discovery_aliases) ||
    !Object.values(cc_discovery_aliases).every(alias)
  ) {
    throw new Error("Invalid catalog settings.");
  }
  const providers = Object.keys(cc_discovery_aliases)
    .map((key) => key.replace(/^(provider|model):/, "").split("/")[0])
    .filter(Boolean);
  return {
    visibility: { hide_paid_models, hide_auto_combos, blocked_providers },
    overrides: feature_flags as Record<string, string>,
    providers: [...new Set(providers)].sort(),
  };
}

export async function readFeaturePanel(signal?: AbortSignal) {
  const [flags, settings] = await Promise.all([readFlags(signal), readSettings(signal)]);
  return { flags, ...settings };
}
export type FeaturePanel = Awaited<ReturnType<typeof readFeaturePanel>>;

// These handlers do not expose ETags or revisions. Recheck just the field
// being replaced, then use the daemon's single-key mutation and response.
export async function editFlag(key: string, expected: string | undefined, value?: string) {
  const { overrides } = await readSettings();
  if (overrides[key] !== expected) throw new Error(stale);
  // Omitting value clears a flag. JSON null means something different in the CC API.
  const result = await rustManagementJson(FLAGS, put({ key, value }));
  if (
    !record(result) ||
    result.key !== key ||
    !source(result.source) ||
    typeof result.effectiveValue !== "string" ||
    typeof result.requiresRestart !== "boolean"
  ) {
    throw new Error("The server did not confirm the flag change. Refresh to verify.");
  }
  return {
    effectiveValue: result.effectiveValue,
    source: result.source,
    requiresRestart: result.requiresRestart,
  };
}

export async function clearFlags(expected: Record<string, string>) {
  const { overrides } = await readSettings();
  if (
    Object.keys(overrides).length !== Object.keys(expected).length ||
    Object.entries(expected).some(([key, value]) => overrides[key] !== value)
  ) {
    throw new Error(stale);
  }
  const result = await rustManagementJson(FLAGS, { method: "DELETE" });
  if (!record(result) || typeof result.cleared !== "number") {
    throw new Error("The server did not confirm the reset. Refresh to verify.");
  }
  return result.cleared;
}

export function parseBlocked(text: string): string[] {
  return [
    ...new Set(
      text
        .split("\n")
        .map((key) => key.trim())
        .filter(Boolean)
    ),
  ].sort();
}

export async function editVisibility<K extends keyof Visibility>(
  key: K,
  expected: Visibility[K],
  value: Visibility[K]
): Promise<Visibility[K]> {
  const { visibility } = await readSettings();
  if (JSON.stringify(visibility[key]) !== JSON.stringify(expected)) throw new Error(stale);
  const result = await rustAdminJson(`${SETTINGS}/${key}`, put(value));
  if (
    !record(result) ||
    result.key !== key ||
    (key === "blocked_providers" ? !strings(result.value) : typeof result.value !== "boolean")
  ) {
    throw new Error("The server did not confirm the catalog setting. Refresh to verify.");
  }
  return result.value as Visibility[K];
}

function ccPath(provider: string) {
  if (
    !provider ||
    provider !== provider.trim() ||
    [".", ".."].includes(provider) ||
    /[\\/]/.test(provider)
  ) {
    throw new Error("Enter a provider ID without a path.");
  }
  return `/api/providers/${encodeURIComponent(provider)}/cc-alias`;
}

export async function readAliases(provider: string, signal?: AbortSignal): Promise<AliasSettings> {
  const data = await rustManagementJson(ccPath(provider), { signal });
  if (
    !record(data) ||
    !(data.provider === null || alias(data.provider)) ||
    !record(data.models) ||
    !Object.values(data.models).every(alias)
  ) {
    throw new Error("Invalid Claude Code overrides.");
  }
  return { provider: data.provider as AliasValue, models: data.models as AliasSettings["models"] };
}

export async function editAlias(
  provider: string,
  modelId: string | undefined,
  expected: AliasValue,
  value: AliasValue
): Promise<AliasSettings> {
  const model = modelId?.trim();
  if (modelId !== undefined && (!model || model.length > 200)) {
    throw new Error("Enter a model ID of up to 200 characters.");
  }
  const current = (settings: AliasSettings) =>
    model
      ? Object.hasOwn(settings.models, model)
        ? settings.models[model]
        : null
      : settings.provider;
  if (current(await readAliases(provider)) !== expected) throw new Error(stale);
  const edit = model ? { scope: "model", modelId: model, value } : { scope: "provider", value };
  const result = await rustManagementJson(ccPath(provider), put(edit));
  if (!record(result) || result.success !== true) {
    throw new Error("The server did not confirm the override. Reload the provider to verify.");
  }
  const saved = await readAliases(provider);
  if (current(saved) !== value) throw new Error(stale);
  return saved;
}

export async function readMetrics(signal?: AbortSignal): Promise<DiscoveryMetrics> {
  const data = await rustManagementJson("/api/settings/cc-discovery-metrics", { signal });
  const count = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 0;
  if (
    !record(data) ||
    !count(data.aliasRequests) ||
    !count(data.discoveryHits) ||
    !record(data.byModel) ||
    !Object.values(data.byModel).every(count)
  ) {
    throw new Error("Invalid Claude Code counters.");
  }
  return {
    aliasRequests: data.aliasRequests,
    discoveryHits: data.discoveryHits,
    byModel: data.byModel as Record<string, number>,
  };
}
