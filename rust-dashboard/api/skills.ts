import { rustAdminFetch } from "./browserClient";

export type SkillMode = "on" | "off" | "auto";
export type SkillsProvider = "skillsmp" | "skillssh";
export type SkillSource = "skillsmp" | "skillssh" | "local";

export const SKILL_MODES: readonly SkillMode[] = ["on", "auto", "off"];

export interface SkillsSettings {
  enabled: boolean;
  provider: SkillsProvider;
}

export const DEFAULT_SKILLS_SETTINGS: SkillsSettings = { enabled: true, provider: "skillssh" };

export interface Skill {
  id: string;
  apiKeyId: string;
  name: string;
  version: string;
  description: string;
  schema: { input?: Record<string, unknown>; output?: Record<string, unknown> };
  handler: string;
  enabled: boolean;
  mode: SkillMode;
  sourceProvider?: SkillSource;
  tags: string[];
  installCount: number;
  createdAt: string;
  updatedAt: string;
}

export interface SkillPage {
  skills: Skill[];
  total: number;
  page: number;
  limit: number;
  totalPages: number;
  provider: SkillsProvider;
  popularDefaults: string[];
}

export interface SkillFilters {
  q?: string;
  mode?: string;
  source?: string;
  page?: number;
}

export interface SkillInstall {
  name: string;
  version: string;
  description: string;
  apiKeyId: string;
  handlerCode: string;
  input: Record<string, unknown>;
}

const object = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

async function request(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => null);
  if (!response.ok) {
    const detail = body?.details?.[0];
    throw new Error(
      body?.error?.message ||
        body?.error ||
        (detail ? `${detail.field}: ${detail.message}` : `Request failed (${response.status})`)
    );
  }
  return body;
}

const json = (method: string, body: unknown): RequestInit => ({
  method,
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(body),
});

export async function listSkills(filters: SkillFilters, signal?: AbortSignal): Promise<SkillPage> {
  const query = new URLSearchParams({ page: String(filters.page ?? 1), limit: "50" });
  if (filters.q) query.set("q", filters.q);
  if (filters.mode) query.set("mode", filters.mode);
  if (filters.source) query.set("source", filters.source);
  const value = await request(`/api/admin/skills?${query}`, { signal });
  if (!object(value) || !Array.isArray(value.skills)) throw new Error("Invalid skills response");
  return value as unknown as SkillPage;
}

export async function getSkillsSettings(signal?: AbortSignal): Promise<SkillsSettings> {
  const value = await request("/api/admin/global-settings", { signal });
  const stored = object(value) && object(value.global_settings) ? value.global_settings.skills : null;
  return object(stored) ? { ...DEFAULT_SKILLS_SETTINGS, ...stored } : DEFAULT_SKILLS_SETTINGS;
}

export async function saveSkillsSettings(settings: SkillsSettings): Promise<void> {
  await request("/api/admin/global-settings/skills", json("PUT", settings));
}

export async function setSkillMode(id: string, mode: SkillMode): Promise<void> {
  await request(`/api/admin/skills/${encodeURIComponent(id)}`, json("PUT", { mode }));
}

export async function deleteSkill(id: string): Promise<void> {
  await request(`/api/admin/skills/${encodeURIComponent(id)}`, { method: "DELETE" });
}

export async function installSkill(install: SkillInstall): Promise<void> {
  await request(
    "/api/admin/skills/install",
    json("POST", {
      name: install.name,
      version: install.version || "1.0.0",
      description: install.description,
      schema: { input: install.input, output: {} },
      handlerCode: install.handlerCode,
      ...(install.apiKeyId ? { apiKeyId: install.apiKeyId } : {}),
    })
  );
}
