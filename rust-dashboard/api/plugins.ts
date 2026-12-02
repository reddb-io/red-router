import { rustAdminFetch } from "./browserClient";

export interface PluginSummary {
  id: string;
  name: string;
  version: string;
  description: string | null;
  author: string | null;
  status: "installed" | "active" | "inactive" | "error";
  enabled: boolean;
  hooks: string[];
  permissions: string[];
  installedAt: string;
  updatedAt: string;
  activatedAt: string | null;
}

export interface PluginConfigField {
  type: "string" | "number" | "boolean" | "select";
  default?: unknown;
  min?: number;
  max?: number;
  enum?: string[];
  description?: string;
}

export interface PluginDetail extends PluginSummary {
  license: string;
  main: string;
  source: string;
  tags: string[];
  config: Record<string, unknown>;
  configSchema: Record<string, PluginConfigField>;
  pluginDir: string;
  errorMessage: string | null;
}

export interface MarketplacePlugin {
  name: string;
  version: string;
  description: string;
  author: string;
  tags: string[];
  rating: number;
  verified: boolean;
}

async function request(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => null);
  if (!response.ok)
    throw new Error(
      body?.error?.message || body?.error || body?.message || `Request failed (${response.status})`
    );
  return body;
}

const send = (method: string, value?: unknown): RequestInit => ({
  method,
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(value ?? {}),
});

const path = (name: string, suffix = "") => `/api/plugins/${encodeURIComponent(name)}${suffix}`;

export async function listPlugins(signal?: AbortSignal): Promise<PluginSummary[]> {
  const value = (await request("/api/plugins", { signal })) as { plugins?: PluginSummary[] } | null;
  if (!value || !Array.isArray(value.plugins)) throw new Error("Invalid plugin response");
  return value.plugins;
}

export async function getPlugin(name: string): Promise<PluginDetail> {
  const value = (await request(path(name))) as { plugin: PluginDetail };
  return value.plugin;
}

export async function installPlugin(directory: string): Promise<void> {
  await request("/api/plugins", send("POST", { path: directory }));
}

export async function scanPlugins(): Promise<{ discovered: number; errors: { name: string; error: string }[] }> {
  return (await request("/api/plugins/scan", send("POST"))) as {
    discovered: number;
    errors: { name: string; error: string }[];
  };
}

export async function setPluginActive(name: string, active: boolean): Promise<void> {
  await request(path(name, active ? "/activate" : "/deactivate"), send("POST"));
}

export async function uninstallPlugin(name: string): Promise<void> {
  await request(path(name), { method: "DELETE" });
}

export async function savePluginConfig(name: string, config: Record<string, unknown>): Promise<void> {
  await request(path(name, "/config"), send("PUT", { config }));
}

export async function listMarketplace(): Promise<MarketplacePlugin[]> {
  const value = (await request("/api/plugins/marketplace")) as { plugins: MarketplacePlugin[] };
  return value.plugins;
}
