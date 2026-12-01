import { rustTenantAccessFetch } from "./browserClient";

export type TenantRole = "admin" | "user";

export interface TenantUser {
  id: string;
  tenantId: string;
  email: string;
  displayName: string | null;
  role: TenantRole;
  hasPassword: boolean;
  disabled: boolean;
  lastLoginAt: string | null;
}

export interface AccessUser {
  id: string;
  tenantId: string;
  email: string;
  displayName: string | null;
  role: TenantRole;
  disabled: boolean;
  lastLoginAt: string | null;
  tenantName: string;
  tenantSlug: string;
  isOwner: boolean;
}

export interface TenantProfile {
  ownerUserId: string | null;
  ownerEmail: string;
  technicalEmail: string;
  billingEmail: string;
  description: string;
  metadata: Record<string, string>;
}

const object = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);
const optionalText = (value: unknown) => value === null || typeof value === "string";

function tenantUser(value: unknown): value is TenantUser {
  return (
    object(value) &&
    ["id", "tenantId", "email"].every((key) => typeof value[key] === "string") &&
    optionalText(value.displayName) &&
    optionalText(value.lastLoginAt) &&
    (value.role === "admin" || value.role === "user") &&
    typeof value.hasPassword === "boolean" &&
    typeof value.disabled === "boolean"
  );
}

function accessUser(value: unknown): value is AccessUser {
  return (
    object(value) &&
    ["id", "tenantId", "email", "tenantName", "tenantSlug"].every(
      (key) => typeof value[key] === "string"
    ) &&
    optionalText(value.displayName) &&
    optionalText(value.lastLoginAt) &&
    (value.role === "admin" || value.role === "user") &&
    typeof value.disabled === "boolean" &&
    typeof value.isOwner === "boolean"
  );
}

function profile(value: unknown): value is TenantProfile {
  return (
    object(value) &&
    optionalText(value.ownerUserId) &&
    ["ownerEmail", "technicalEmail", "billingEmail", "description"].every(
      (key) => typeof value[key] === "string"
    ) &&
    object(value.metadata) &&
    Object.values(value.metadata).every((field) => typeof field === "string")
  );
}

async function request(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustTenantAccessFetch(path, init);
  const body = await response.json().catch(() => null);
  if (!response.ok)
    throw new Error(body?.error?.message || body?.error || `Request failed (${response.status})`);
  return body;
}

function json(method: "POST" | "PUT" | "PATCH", body: unknown): RequestInit {
  return { method, headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) };
}

const tenantPath = (tenantId: string) => `/api/tenants/${encodeURIComponent(tenantId)}`;

export async function listAccessUsers(tenantId: string): Promise<AccessUser[]> {
  const value = await request(`/api/access/users?tenant=${encodeURIComponent(tenantId)}`);
  if (!object(value) || !Array.isArray(value.users) || !value.users.every(accessUser)) {
    throw new Error("Invalid access user response");
  }
  return value.users;
}

export async function createTenantUser(
  tenantId: string,
  input: { email: string; displayName?: string; role: TenantRole }
): Promise<TenantUser> {
  const value = await request(`${tenantPath(tenantId)}/users`, json("POST", input));
  if (!object(value) || !tenantUser(value.user)) throw new Error("Invalid tenant user response");
  return value.user;
}

export async function updateTenantUser(
  tenantId: string,
  userId: string,
  patch: { role?: TenantRole; disabled?: boolean }
): Promise<TenantUser> {
  const value = await request(
    `${tenantPath(tenantId)}/users/${encodeURIComponent(userId)}`,
    json("PATCH", patch)
  );
  if (!object(value) || !tenantUser(value.user)) throw new Error("Invalid tenant user response");
  return value.user;
}

export async function deleteTenantUser(tenantId: string, userId: string): Promise<void> {
  await request(`${tenantPath(tenantId)}/users/${encodeURIComponent(userId)}`, {
    method: "DELETE",
  });
}

export async function inviteTenantUser(
  tenantId: string,
  userId: string
): Promise<{ token: string; expiresAt: string }> {
  const value = await request(
    `${tenantPath(tenantId)}/users/${encodeURIComponent(userId)}/invite`,
    { method: "POST" }
  );
  if (!object(value) || typeof value.token !== "string" || typeof value.expiresAt !== "string") {
    throw new Error("Invalid invitation response");
  }
  return { token: value.token, expiresAt: value.expiresAt };
}

export async function getTenantProfile(tenantId: string): Promise<TenantProfile> {
  const value = await request(`${tenantPath(tenantId)}/profile`);
  if (!object(value) || !profile(value.profile)) throw new Error("Invalid tenant profile response");
  return value.profile;
}

export async function saveTenantProfile(
  tenantId: string,
  input: TenantProfile
): Promise<TenantProfile> {
  const value = await request(`${tenantPath(tenantId)}/profile`, json("PUT", input));
  if (!object(value) || !profile(value.profile)) throw new Error("Invalid tenant profile response");
  return value.profile;
}
