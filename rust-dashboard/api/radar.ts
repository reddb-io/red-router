import type { rustManagementJson } from "./browserClient";

export const feeds = ["catalog", "referrals", "offers", "intel"] as const;
export type Feed = (typeof feeds)[number];
export type ManualSync = Exclude<Feed, "referrals"> | "all";
export interface CacheInfo {
  available: boolean;
  version?: string;
  tier?: "community" | "live";
  fetchedAt?: string;
  generatedAt?: string | null;
}

export interface ModelId {
  provider: string;
  modelId: string;
}

export interface RadarModel extends ModelId {
  displayName: string;
  familyId?: string | null;
  freeType: string;
  monthlyTokens: number;
  creditTokens: number;
  poolKey?: string | null;
  contextWindow?: number | null;
  tos: string;
  enabled: boolean;
  disabledBy?: "radar";
  origin: "baseline" | "local" | "radar";
  capabilities?: Record<"tools" | "vision" | "thinking", boolean | null>;
  limits?: Record<"rpm" | "rpd" | "tpm" | "tpd", number | null>;
}

export interface LocalModel extends ModelId {
  displayName: string | null;
  enabled: boolean | null;
  tombstoned: boolean;
}

interface Settings {
  optIn: boolean;
  hasSupporterKey: boolean;
  supporterKeyMasked: string | null;
  contributorClaimUrl: string | null;
  supporterPlansUrl: string | null;
}

export interface ActiveRadar {
  enabled: true;
  settings: Settings;
  caches: Record<Feed, CacheInfo>;
  models: RadarModel[];
  local: LocalModel[];
}
export type RadarView = ActiveRadar | { enabled: false };

interface Referral {
  provider: string;
  url: string;
  requiredAction: string | null;
  validUntil: string | null;
  isDefault: boolean;
}

interface Offer {
  provider: string;
  title: { en: string };
  description: { en: string };
  conditions: { en: string };
  validUntil: string | null;
  url: string;
  partner: boolean;
  benefit:
    | { kind: "percent_off"; basisPoints: number }
    | { kind: "credit"; amountMinor: number; currency: string }
    | { kind: "trial_days"; days: number };
}

interface Ranking extends ModelId {
  rank: number;
  category: string;
  rating: number;
  matches: number;
}

export type FeedContent =
  | { type: "offers"; offers: Offer[] }
  | { type: "referrals"; fixed: Referral[]; campaigns: Referral[] }
  | { type: "intel"; rankings: Ranking[] };

export function externalLink(value: unknown) {
  if (typeof value !== "string") return null;
  try {
    const url = new URL(value);
    return url.protocol === "https:" && !url.username && !url.password ? url.href : null;
  } catch {
    return null;
  }
}

export const validSupporterKey = (value: string) => /^omr_[a-f0-9]{40}$/.test(value);

export const modelKey = (id: ModelId) => id.provider + "/" + id.modelId;

export function matchesModel(
  item: ModelId & { displayName?: string | null; familyId?: string | null },
  query: string
) {
  const text = [modelKey(item), item.displayName, item.familyId].join(" ").toLowerCase();
  return query
    .toLowerCase()
    .trim()
    .split(/\s+/)
    .every((term) => text.includes(term));
}

const syncStatuses: Record<string, string> = {
  updated: "Updated",
  stale: "No newer data",
  disabled: "Radar is off",
  opt_out: "Sync paused",
  invalid_signature: "Signature rejected",
  invalid_schema: "Invalid feed format",
  no_key: "Supporter key required",
  wrong_tier: "Supporter access required",
  too_large: "Feed size limit exceeded",
  error: "Download failed",
};

const object = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);

export interface SyncResult {
  feed: Feed;
  message: string;
  failed: boolean;
}

function syncResult(feed: Feed, value: unknown): SyncResult {
  const status = object(value) && typeof value.status === "string" ? value.status : "error";
  return {
    feed,
    message: Object.hasOwn(syncStatuses, status) ? syncStatuses[status] : "Unknown response",
    failed: !["updated", "stale", "no_key"].includes(status),
  };
}

const flagsPath = "/api/settings/feature-flags";
const localPath = "/api/radar/local-model-state";
const settingsPath = "/api/radar/settings";

const write = (method: string, value: unknown): RequestInit => ({
  method,
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(value),
});

export function createRadarApi(request: typeof rustManagementJson) {
  return {
    async read(signal?: AbortSignal): Promise<RadarView> {
      const flags = await request(flagsPath, { signal });
      const flag =
        object(flags) && Array.isArray(flags.flags)
          ? flags.flags.find((item: unknown) => object(item) && item.key === "RADAR_ENABLED")
          : null;
      if (!object(flag) || typeof flag.effectiveValue !== "string")
        throw new Error("Missing Radar flag");
      if (!["true", "1", "yes"].includes(flag.effectiveValue)) return { enabled: false };

      // GET referrals may perform a network fetch. Keep it out of all view
      // loads, including tab changes and refreshes after a configuration write.
      const [settings, status, catalog, local] = await Promise.all([
        request(settingsPath, { signal }),
        request("/api/radar/status", { signal }),
        request("/api/radar/catalog", { signal }),
        request(localPath, { signal }),
      ]);
      if (
        !object(settings) ||
        typeof settings.optIn !== "boolean" ||
        typeof settings.hasSupporterKey !== "boolean" ||
        !object(status) ||
        !object(status.feeds) ||
        !object(catalog) ||
        !Array.isArray(catalog.entries) ||
        !object(local) ||
        !Array.isArray(local.states)
      )
        throw new Error("Incomplete Radar response");
      const caches = status.feeds;
      for (const feed of feeds) {
        const cache = caches[feed];
        if (!object(cache) || typeof cache.available !== "boolean")
          throw new Error("Invalid cache metadata");
      }
      const mask = settings.supporterKeyMasked;
      return {
        enabled: true,
        settings: {
          optIn: settings.optIn,
          hasSupporterKey: settings.hasSupporterKey,
          supporterKeyMasked:
            typeof mask === "string" && /^omr_\*{4}[a-f0-9]{4}$/.test(mask) ? mask : null,
          contributorClaimUrl: externalLink(settings.contributorClaimUrl),
          supporterPlansUrl: externalLink(settings.supporterPlansUrl),
        },
        caches: caches as Record<Feed, CacheInfo>,
        models: catalog.entries,
        local: local.states,
      };
    },
    setFeature(enabled: boolean) {
      return request(flagsPath, write("PUT", { key: "RADAR_ENABLED", value: String(enabled) }));
    },
    async settings(change: { optIn: boolean } | { supporterKey: string | null }) {
      if (
        "supporterKey" in change &&
        change.supporterKey !== null &&
        !validSupporterKey(change.supporterKey)
      ) {
        throw new Error("Invalid supporter key");
      }
      const saved = await request(settingsPath, write("POST", change));
      if (!object(saved) || saved.ok !== true) throw new Error("Settings not saved");
    },
    async sync(channel: ManualSync): Promise<SyncResult[]> {
      const path =
        channel === "all" ? "sync-all" : channel === "catalog" ? "sync" : channel + "/sync";
      const response = await request("/api/radar/" + path, write("POST", {}));
      if (channel !== "all") return [syncResult(channel, response)];
      return feeds.map((feed) => syncResult(feed, object(response) ? response[feed] : null));
    },
    async load(feed: FeedContent["type"]): Promise<FeedContent> {
      const value = await request("/api/radar/" + feed);
      if (object(value)) {
        if (feed === "offers" && Array.isArray(value.offers))
          return { type: feed, offers: value.offers };
        if (feed === "referrals" && Array.isArray(value.fixed) && Array.isArray(value.campaigns)) {
          return { type: feed, fixed: value.fixed, campaigns: value.campaigns };
        }
        if (feed === "intel") {
          if (value.intel === null) return { type: feed, rankings: [] };
          if (object(value.intel) && Array.isArray(value.intel.rankings))
            return { type: feed, rankings: value.intel.rankings };
        }
      }
      throw new Error("Invalid feed response");
    },
    edit({ provider, modelId }: ModelId, displayName: string, enabled: boolean | null) {
      return request(
        localPath,
        write("PATCH", { provider, modelId, displayName: displayName.trim() || null, enabled })
      );
    },
    hide({ provider, modelId }: ModelId, tombstoned: boolean) {
      return request(localPath, write("PUT", { provider, modelId, tombstoned }));
    },
    reset({ provider, modelId }: ModelId) {
      return request(localPath + "?" + new URLSearchParams({ provider, modelId }), {
        method: "DELETE",
      });
    },
  };
}
