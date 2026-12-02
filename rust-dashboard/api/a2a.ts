import { rustAdminFetch } from "./browserClient";

export type A2aTaskState = "submitted" | "working" | "completed" | "failed" | "cancelled";

export const A2A_TASK_STATES: readonly A2aTaskState[] = [
  "submitted",
  "working",
  "completed",
  "failed",
  "cancelled",
];

export interface A2aSkill {
  id: string;
  name: string;
  description: string;
  tags: string[];
  examples: string[];
}

export interface A2aStatus {
  status: "ok" | "disabled";
  enabled: boolean;
  tasks: {
    counts: Record<A2aTaskState, number>;
    total: number;
    activeStreams: number;
    lastTaskAt: string | null;
  };
  agent: { name: string; description: string; version: string; url: string } | null;
  skills: A2aSkill[];
}

export interface A2aTaskEvent {
  timestamp: string;
  state: string;
  message?: string;
}

export interface A2aTask {
  id: string;
  skill: string;
  state: A2aTaskState;
  input: { skill?: string; messages?: Array<{ role: string; content: string }>; metadata?: unknown };
  artifacts: Array<{ type?: string; content?: unknown }>;
  events: A2aTaskEvent[];
  metadata: Record<string, unknown>;
  createdAt: string;
  updatedAt: string;
  expiresAt: string;
  owner?: string;
}

export interface A2aTaskPage {
  tasks: A2aTask[];
  total: number;
  limit: number;
  offset: number;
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

export async function getA2aStatus(signal?: AbortSignal): Promise<A2aStatus> {
  const value = await request("/api/a2a/status", { signal });
  if (!object(value) || typeof value.enabled !== "boolean" || !object(value.tasks)) {
    throw new Error("Invalid A2A status response");
  }
  return value as unknown as A2aStatus;
}

export async function setA2aEnabled(enabled: boolean): Promise<void> {
  await request("/api/admin/settings/a2a", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ enabled }),
  });
}

export async function listA2aTasks(
  filters: { state?: string; skill?: string; offset?: number; limit?: number },
  signal?: AbortSignal
): Promise<A2aTaskPage> {
  const query = new URLSearchParams({
    limit: String(filters.limit ?? 50),
    offset: String(filters.offset ?? 0),
  });
  if (filters.state) query.set("state", filters.state);
  if (filters.skill) query.set("skill", filters.skill);
  const value = await request(`/api/a2a/tasks?${query}`, { signal });
  if (!object(value) || !Array.isArray(value.tasks)) throw new Error("Invalid A2A task response");
  return value as unknown as A2aTaskPage;
}

export async function cancelA2aTask(id: string): Promise<void> {
  await request(`/api/a2a/tasks/${encodeURIComponent(id)}/cancel`, { method: "POST" });
}
