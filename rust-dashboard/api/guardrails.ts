import { rustAdminFetch } from "./browserClient";

export type PiiResponseMode = "redact" | "warn" | "block" | "off";
export type InjectionGuardMode = "off" | "warn" | "log" | "block";

export interface ContentFilterRule {
  id: string;
  label: string;
  type: "keyword" | "regex";
  pattern: string;
  scope: "request" | "response" | "both";
  action: "block" | "flag";
  enabled: boolean;
  whole_word?: boolean;
}

export interface GuardrailSettings {
  assignments?: {
    global?: Array<{ id: string; enabled: boolean; priority: number }>;
    by_key?: Record<string, { disabled: string[]; enabled: string[] }>;
    by_group?: Record<string, { disabled: string[]; enabled: string[] }>;
  };
  content_filter?: { enabled: boolean; rules: ContentFilterRule[] };
  pii_request_redaction?: boolean;
  pii_response_sanitization?: boolean;
  pii_response_mode?: PiiResponseMode;
  injection_guard_mode?: InjectionGuardMode;
}

export interface GuardrailCatalogEntry {
  id: string;
  label: string;
  description: string;
  stage: "request" | "both";
  defaultPriority: number;
  defaultEnabled: boolean;
  mutatesData: boolean;
}

export interface GuardrailListing {
  guardrails: Array<{ name: string; enabled: boolean; priority: number }>;
  catalog: GuardrailCatalogEntry[];
  settings: GuardrailSettings;
  effective: {
    pii_request_redaction: boolean;
    pii_response_sanitization: boolean;
    pii_response_mode: PiiResponseMode;
    injection_guard_mode: InjectionGuardMode;
  };
}

export interface GuardrailEvent {
  id: number;
  ts: number;
  guardrailId: string;
  stage: "request" | "response";
  action: "block" | "flag" | "mask";
  apiKeyId: string | null;
  requestId: string | null;
  ruleId: string | null;
}

export interface GuardrailEventCounts {
  guardrailId: string;
  block: number;
  flag: number;
  mask: number;
  total: number;
}

export interface GuardrailEventPage {
  events: GuardrailEvent[];
  counts24h: GuardrailEventCounts[];
  windowStart: number;
  retentionDays: number;
}

const object = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

async function request(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => null);
  if (!response.ok)
    throw new Error(body?.error?.message || body?.error || `Request failed (${response.status})`);
  return body;
}

export async function getGuardrails(signal?: AbortSignal): Promise<GuardrailListing> {
  const value = await request("/api/admin/guardrails", { signal });
  if (
    !object(value) ||
    !Array.isArray(value.guardrails) ||
    !Array.isArray(value.catalog) ||
    !object(value.settings) ||
    !object(value.effective)
  ) {
    throw new Error("Invalid guardrail response");
  }
  return value as unknown as GuardrailListing;
}

export async function listGuardrailEvents(
  filters: { guardrail?: string; limit?: number } = {},
  signal?: AbortSignal
): Promise<GuardrailEventPage> {
  const query = new URLSearchParams({ limit: String(filters.limit ?? 100) });
  if (filters.guardrail) query.set("guardrail", filters.guardrail);
  const value = await request(`/api/admin/guardrails/events?${query}`, { signal });
  if (!object(value) || !Array.isArray(value.events) || !Array.isArray(value.counts24h)) {
    throw new Error("Invalid guardrail event response");
  }
  return value as unknown as GuardrailEventPage;
}

export async function saveGuardrailSettings(settings: GuardrailSettings): Promise<void> {
  await request("/api/admin/global-settings/guardrails", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });
}
