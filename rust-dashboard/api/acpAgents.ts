import { rustAdminFetch } from "./browserClient";

export interface AcpAgent {
  id: string;
  name: string;
  binary: string;
  versionCommand: string;
  providerAlias: string;
  spawnArgs: string[];
  protocol: "stdio" | "http";
  installed: boolean;
  version: string | null;
  isCustom: boolean;
}

export interface AcpAgentListing {
  agents: AcpAgent[];
  summary: { total: number; installed: number; notFound: number; builtIn: number; custom: number };
}

export interface CustomAgentInput {
  id: string;
  name: string;
  binary: string;
  versionCommand: string;
  providerAlias?: string;
  spawnArgs?: string[];
  protocol?: "stdio" | "http";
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

export async function listAcpAgents(signal?: AbortSignal): Promise<AcpAgentListing> {
  const value = (await request("/api/acp/agents", { signal })) as AcpAgentListing | null;
  if (!value || !Array.isArray(value.agents)) throw new Error("Invalid ACP agent response");
  return value;
}

export async function refreshAcpAgents(): Promise<void> {
  await request("/api/acp/agents", post({ action: "refresh" }));
}

export async function addAcpAgent(input: CustomAgentInput): Promise<void> {
  await request("/api/acp/agents", post(input));
}

export async function removeAcpAgent(id: string): Promise<void> {
  await request(`/api/acp/agents?id=${encodeURIComponent(id)}`, { method: "DELETE" });
}
