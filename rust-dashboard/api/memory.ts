import { rustAdminFetch } from "./browserClient";

export type MemoryType = "factual" | "episodic" | "procedural" | "semantic";
export type MemoryStrategy = "recent" | "semantic" | "hybrid";

export const MEMORY_TYPES: readonly MemoryType[] = ["factual", "episodic", "procedural", "semantic"];

export interface MemorySettings {
  enabled: boolean;
  maxTokens: number;
  retentionDays: number;
  strategy: MemoryStrategy;
}

export interface MemoryEntry {
  id: string;
  apiKeyId: string;
  sessionId: string;
  type: MemoryType;
  key: string;
  content: string;
  metadata: Record<string, unknown>;
  createdAt: string | null;
  updatedAt: string | null;
  expiresAt: string | null;
  accessCount: number;
  lastAccessedAt: string | null;
}

export interface MemoryPage {
  data: MemoryEntry[];
  total: number;
  page: number;
  limit: number;
  totalPages: number;
  stats: { total: number; byType: Record<string, number>; tokensUsed: number };
}

export interface MemoryFilters {
  apiKeyId?: string;
  type?: string;
  q?: string;
  page?: number;
  limit?: number;
}

const object = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

async function request(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => null);
  if (!response.ok)
    throw new Error(
      body?.error?.message || body?.error || body?.message || `Request failed (${response.status})`
    );
  return body;
}

const json = (method: string, value: unknown): RequestInit => ({
  method,
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(value),
});

export async function listMemories(filters: MemoryFilters, signal?: AbortSignal): Promise<MemoryPage> {
  const query = new URLSearchParams({
    page: String(filters.page ?? 1),
    limit: String(filters.limit ?? 50),
  });
  if (filters.apiKeyId) query.set("apiKeyId", filters.apiKeyId);
  if (filters.type) query.set("type", filters.type);
  if (filters.q) query.set("q", filters.q);
  const value = await request(`/api/admin/memory?${query}`, { signal });
  if (!object(value) || !Array.isArray(value.data) || !object(value.stats)) {
    throw new Error("Invalid memory response");
  }
  return value as unknown as MemoryPage;
}

export async function createMemory(input: {
  apiKeyId: string;
  type: MemoryType;
  key: string;
  content: string;
}): Promise<void> {
  await request("/api/admin/memory", json("POST", input));
}

export async function updateMemory(
  id: string,
  patch: Partial<Pick<MemoryEntry, "type" | "key" | "content">>
): Promise<void> {
  await request(`/api/admin/memory/${encodeURIComponent(id)}`, json("PUT", patch));
}

export async function deleteMemory(id: string): Promise<void> {
  await request(`/api/admin/memory/${encodeURIComponent(id)}`, { method: "DELETE" });
}

export async function getMemorySettings(signal?: AbortSignal): Promise<MemorySettings> {
  const value = await request("/api/admin/settings/memory", { signal });
  if (!object(value) || typeof value.enabled !== "boolean") {
    throw new Error("Invalid memory settings response");
  }
  return value as unknown as MemorySettings;
}

export async function saveMemorySettings(settings: MemorySettings): Promise<MemorySettings> {
  return (await request("/api/admin/settings/memory", json("PUT", settings))) as MemorySettings;
}
