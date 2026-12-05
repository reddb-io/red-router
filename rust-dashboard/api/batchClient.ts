export interface BatchFile {
  id: string;
  filename: string;
  purpose: string;
  bytes: number;
  created_at: number;
  expires_at: number | null;
}

export interface Batch {
  id: string;
  endpoint: string;
  status: string;
  created_at: number;
  completed_at: number | null;
  failed_at: number | null;
  cancelled_at: number | null;
  expires_at: number | null;
  completion_window: string;
  input_file_id: string;
  output_file_id: string | null;
  error_file_id: string | null;
  request_counts: { total: number; completed: number; failed: number };
  metadata: Record<string, string> | null;
  errors: { data?: { code?: string; message?: string; line?: number }[] } | null;
  model: string | null;
}

export interface ResourcePage<T> {
  data: T[];
  total_count: number;
  last_id: string | null;
  has_more: boolean;
}

export interface NewBatch {
  input_file_id: string;
  endpoint: string;
  completion_window: "24h";
  metadata?: Record<string, string>;
  output_expires_after?: { anchor: "created_at"; seconds: number };
}

export { SUPPORTED_BATCH_ENDPOINTS as batchEndpoints } from "../../src/shared/constants/batchEndpoints";

const filesPath = "/v1/files";
const batchesPath = "/v1/batches";
const filePath = (id: string) => `${filesPath}/${encodeURIComponent(id)}`;
const batchPath = (id: string) => `${batchesPath}/${encodeURIComponent(id)}`;

async function request(key: string, path: string, init: RequestInit = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set("Authorization", `Bearer ${key}`);
  const response = await fetch(path, { ...init, headers, credentials: "omit", cache: "no-store" });
  if (!response.ok) {
    const value = await response.json().catch(() => null);
    const message = value?.error?.message;
    throw new Error(
      typeof message === "string" ? message : `Request failed (HTTP ${response.status}).`
    );
  }
  return response;
}

async function json<T>(key: string, path: string, init?: RequestInit): Promise<T> {
  return (await request(key, path, init)).json();
}

function list<T>(
  key: string,
  path: string,
  after: string | null,
  signal: AbortSignal,
  purpose?: string
) {
  const query = new URLSearchParams({ limit: "20" });
  if (after) query.set("after", after);
  if (purpose) query.set("purpose", purpose);
  return json<ResourcePage<T>>(key, `${path}?${query}`, { signal });
}

export function listFiles(
  key: string,
  after: string | null,
  signal: AbortSignal,
  purpose?: string
) {
  return list<BatchFile>(key, filesPath, after, signal, purpose);
}

export function listBatches(key: string, after: string | null, signal: AbortSignal) {
  return list<Batch>(key, batchesPath, after, signal);
}

export function uploadFile(key: string, file: File, purpose: string, expiresAfter?: number) {
  const body = new FormData();
  body.set("file", file);
  body.set("purpose", purpose);
  if (expiresAfter !== undefined) {
    body.set("expires_after[anchor]", "created_at");
    body.set("expires_after[seconds]", String(expiresAfter));
  }
  return json<BatchFile>(key, filesPath, { method: "POST", body });
}

export function getFile(key: string, id: string, signal?: AbortSignal) {
  return json<BatchFile>(key, filePath(id), { signal });
}

export function deleteFile(key: string, id: string) {
  return request(key, filePath(id), { method: "DELETE" });
}

export function fileContent(key: string, id: string, signal?: AbortSignal) {
  return request(key, `${filePath(id)}/content`, { signal });
}

export function createBatch(key: string, body: NewBatch) {
  return json<Batch>(key, batchesPath, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
}

export function getBatch(key: string, id: string, signal?: AbortSignal) {
  return json<Batch>(key, batchPath(id), { signal });
}

export function cancelBatch(key: string, id: string) {
  return json<Batch>(key, `${batchPath(id)}/cancel`, { method: "POST" });
}

export function deleteCompletedBatches(key: string) {
  return json<{ deletedBatches: number; deletedFiles: number; hasMore: boolean }>(
    key,
    `${batchesPath}/delete-completed`,
    { method: "DELETE" }
  );
}

export async function downloadFile(key: string, id: string) {
  const response = await fileContent(key, id);
  const disposition = response.headers.get("Content-Disposition") ?? "";
  const encoded = /filename\*=UTF-8''([^;]+)/i.exec(disposition)?.[1];
  const fallback = /filename="([^"]+)"/i.exec(disposition)?.[1] ?? id;
  let filename = fallback;
  if (encoded) {
    try {
      filename = decodeURIComponent(encoded);
    } catch {
      // Use the sanitized filename supplied by the server.
    }
  }
  const url = URL.createObjectURL(await response.blob());
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
}

export async function previewFile(key: string, id: string, signal: AbortSignal) {
  const response = await fileContent(key, id, signal);
  const reader = response.body?.getReader();
  if (!reader) return { text: "", truncated: false };
  const limit = 16 * 1024;
  const decoder = new TextDecoder();
  let remaining = limit;
  let text = "";
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return { text: text + decoder.decode(), truncated: false };
      if (value.length > remaining) {
        return {
          text: text + decoder.decode(value.subarray(0, remaining), { stream: true }),
          truncated: true,
        };
      }
      text += decoder.decode(value, { stream: true });
      remaining -= value.length;
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
}
