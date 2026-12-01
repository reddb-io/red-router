import { rustAdminFetch } from "./browserClient";

export type CapabilityOverrideKey =
  | "context_length"
  | "max_input_tokens"
  | "max_output_tokens"
  | "reasoning_efforts";

export interface CapabilityOverride {
  provider: string;
  modelId: string;
  target: string;
  key: CapabilityOverrideKey;
  value: number | string[];
  refreshedAt: string;
}

const PATH = "/api/admin/model-capability-overrides";
const KEYS: readonly string[] = [
  "context_length",
  "max_input_tokens",
  "max_output_tokens",
  "reasoning_efforts",
];

const object = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

function override(value: unknown): value is CapabilityOverride {
  if (!object(value)) return false;
  if (
    !["provider", "modelId", "target", "key", "refreshedAt"].every(
      (key) => typeof value[key] === "string"
    ) ||
    !KEYS.includes(value.key as string)
  )
    return false;
  return value.key === "reasoning_efforts"
    ? Array.isArray(value.value) && value.value.every((effort) => typeof effort === "string")
    : Number.isSafeInteger(value.value) && (value.value as number) > 0;
}

async function request(path: string, init?: RequestInit): Promise<CapabilityOverride[]> {
  const response = await rustAdminFetch(path, init);
  const body = await response.json().catch(() => null);
  if (!response.ok)
    throw new Error(body?.error?.message || body?.error || `Request failed (${response.status})`);
  if (!object(body) || !Array.isArray(body.overrides) || !body.overrides.every(override))
    throw new Error("Invalid model capability overrides response");
  return body.overrides as CapabilityOverride[];
}

export function listCapabilityOverrides(signal?: AbortSignal): Promise<CapabilityOverride[]> {
  return request(PATH, { signal });
}

export function saveCapabilityOverride(input: {
  target: string;
  key: CapabilityOverrideKey;
  value: string;
}): Promise<CapabilityOverride[]> {
  return request(PATH, {
    method: "PATCH",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(input),
  });
}

export function removeCapabilityOverride(
  row: Pick<CapabilityOverride, "target" | "key">
): Promise<CapabilityOverride[]> {
  return request(`${PATH}?${new URLSearchParams({ target: row.target, key: row.key })}`, {
    method: "DELETE",
  });
}
