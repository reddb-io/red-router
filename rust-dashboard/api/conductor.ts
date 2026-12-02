import { rustAdminFetch } from "./browserClient";

export interface FleetRunner {
  id: string;
  name: string;
  clis: string[];
  online: boolean;
  draining: boolean;
}

export interface FleetTask {
  id: string;
  status: string;
  mode: string;
  repo: string | null;
  runner: string | null;
  summary: string | null;
  branch: string | null;
  error: string | null;
  updated_at: string | null;
}

export interface FleetSnapshot {
  offline: boolean;
  runners: FleetRunner[];
  tasks: FleetTask[];
}

export interface ConductorTaskDetail extends FleetTask {
  prompt: string | null;
  base_ref: string | null;
  tests: unknown;
  council: unknown;
  created_at: string | null;
  cli: string | null;
  model: string | null;
}

export interface ConductorTaskInput {
  repoUrl: string;
  prompt: string;
  baseRef?: string;
  mode?: string;
  cli?: string;
  model?: string;
}

export interface FaroAnswer {
  text: string;
  pending: unknown;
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

export async function getFleet(signal?: AbortSignal): Promise<FleetSnapshot> {
  const value = (await request("/api/conductor/fleet", { signal })) as FleetSnapshot | null;
  if (!value || !Array.isArray(value.runners) || !Array.isArray(value.tasks))
    throw new Error("Invalid Conductor fleet response");
  return value;
}

export async function getConductorTask(id: string): Promise<ConductorTaskDetail> {
  return (await request(`/api/conductor/tasks/${encodeURIComponent(id)}`)) as ConductorTaskDetail;
}

export async function createConductorTask(input: ConductorTaskInput): Promise<string> {
  const value = (await request("/api/conductor/tasks", post(input))) as { task_id: string };
  return value.task_id;
}

export async function cancelConductorTask(id: string): Promise<void> {
  await request(`/api/conductor/tasks/${encodeURIComponent(id)}/cancel`, post({}));
}

export async function askFaro(message: string): Promise<FaroAnswer> {
  return (await request("/api/conductor/ask", post({ message }))) as FaroAnswer;
}
