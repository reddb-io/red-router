import { rustAdminFetch } from "./browserClient";
import type { PlaygroundMessage } from "../playgroundSessions";

export interface ConversationSummary {
  id: string;
  title: string;
  model: string;
  createdAt: number;
  updatedAt: number;
  version: string;
}

export interface SavedConversation extends ConversationSummary {
  system?: string;
  messages: PlaygroundMessage[];
}

export interface ConversationDraft {
  id: string;
  title: string;
  model: string;
  system?: string;
  messages: PlaygroundMessage[];
  version?: string;
}

export class HistoryError extends Error {
  constructor(
    message: string,
    public status: number
  ) {
    super(message);
  }
}

const path = "/api/admin/playground/sessions";

async function request(url: string, init?: RequestInit) {
  const response = await rustAdminFetch(url, init);
  if (!response.ok) {
    const body = await response.json().catch(() => null);
    const message = body?.error?.message;
    throw new HistoryError(
      typeof message === "string" ? message : `History request failed (${response.status}).`,
      response.status
    );
  }
  return response;
}

export async function listConversations(
  after: string | null,
  signal: AbortSignal
): Promise<{
  data: ConversationSummary[];
  nextCursor: string | null;
}> {
  const query = new URLSearchParams({ limit: "20" });
  if (after) query.set("after", after);
  return (await request(`${path}?${query}`, { signal })).json();
}

export async function getConversation(
  id: string,
  signal?: AbortSignal
): Promise<SavedConversation> {
  return (await request(`${path}/${encodeURIComponent(id)}`, { signal })).json();
}

export async function saveConversation(draft: ConversationDraft): Promise<SavedConversation> {
  const { id, ...body } = draft;
  return (
    await request(`${path}/${encodeURIComponent(id)}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    })
  ).json();
}

export async function removeConversation(id: string, version: string) {
  const query = new URLSearchParams({ version });
  await request(`${path}/${encodeURIComponent(id)}?${query}`, { method: "DELETE" });
}
