import { rustAdminFetch } from "./browserClient";

export const CLOUD_AGENT_PROVIDERS = [
  { id: "jules", name: "Jules" },
  { id: "devin", name: "Devin" },
  { id: "codex-cloud", name: "Codex Cloud" },
  { id: "cursor-cloud", name: "Cursor Cloud" },
] as const;

export interface CloudAgentActivity {
  id: string;
  type: string;
  content: string;
  timestamp: string;
}

export interface CloudAgentTask {
  id: string;
  providerId: string;
  externalId: string | null;
  status: string;
  prompt: string;
  source: { repoName?: string; repoUrl?: string; branch?: string };
  options: Record<string, unknown>;
  result: { prUrl?: string; summary?: string } | null;
  activities: CloudAgentActivity[];
  error: string | null;
  createdAt: string;
  updatedAt: string;
  completedAt: string | null;
}

export interface CloudAgentCredential {
  providerId: string;
  apiKey: string;
  baseUrl: string | null;
  updatedAt: string;
}

export interface CloudAgentHealth {
  id: string;
  name: string;
  connected: boolean;
  latencyMs: number;
  error?: string;
}

export interface NewCloudAgentTask {
  providerId: string;
  prompt: string;
  source: { repoName: string; repoUrl: string; branch?: string };
  options?: { autoCreatePr?: boolean; planApprovalRequired?: boolean };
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

const post = (value: unknown): RequestInit => ({
  method: "POST",
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(value),
});

export async function listCloudAgentTasks(signal?: AbortSignal): Promise<CloudAgentTask[]> {
  const value = (await request("/api/v1/agents/tasks?limit=100", { signal })) as {
    data?: CloudAgentTask[];
  } | null;
  if (!value || !Array.isArray(value.data)) throw new Error("Invalid cloud agent response");
  return value.data;
}

export async function getCloudAgentTask(id: string): Promise<CloudAgentTask> {
  const value = (await request(`/api/v1/agents/tasks/${encodeURIComponent(id)}`)) as {
    data: CloudAgentTask;
  };
  return value.data;
}

export async function createCloudAgentTask(input: NewCloudAgentTask): Promise<void> {
  await request("/api/v1/agents/tasks", post(input));
}

export async function cloudAgentTaskAction(
  id: string,
  action: { action: "approve" | "cancel" } | { action: "message"; message: string }
): Promise<void> {
  await request(`/api/v1/agents/tasks/${encodeURIComponent(id)}`, post(action));
}

export async function deleteCloudAgentTask(id: string): Promise<void> {
  await request(`/api/v1/agents/tasks/${encodeURIComponent(id)}`, { method: "DELETE" });
}

export async function listCloudAgentCredentials(): Promise<CloudAgentCredential[]> {
  const value = (await request("/api/v1/agents/credentials")) as { data: CloudAgentCredential[] };
  return value.data;
}

export async function saveCloudAgentCredential(input: {
  providerId: string;
  apiKey: string;
  baseUrl?: string;
}): Promise<void> {
  await request("/api/v1/agents/credentials", post(input));
}

export async function cloudAgentHealth(): Promise<CloudAgentHealth[]> {
  const value = (await request("/api/v1/agents/health")) as { providers: CloudAgentHealth[] };
  return value.providers;
}
