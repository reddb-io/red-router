import type { PlaygroundToolCall } from "./playgroundStream";

export interface PlaygroundMetrics {
  model: string;
  latencyMs: number;
  firstTokenMs?: number;
  promptTokens?: number;
  completionTokens?: number;
}

export interface PlaygroundMessage {
  role: "user" | "assistant" | "tool";
  content: string;
  /** Attached images as data URLs (user turns). */
  images?: string[];
  /** Tool calls the assistant asked for. */
  toolCalls?: PlaygroundToolCall[];
  /** The call a tool turn answers. */
  toolCallId?: string;
  reasoning?: string;
  metrics?: PlaygroundMetrics;
}

export interface PlaygroundSession {
  id: string;
  title: string;
  model: string;
  createdAt: number;
  updatedAt: number;
  messages: PlaygroundMessage[];
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export const SESSIONS_KEY = "redrouter.rust.playground.sessions";
export const MAX_SESSIONS = 30;
export const MAX_MESSAGES = 200;
export const MAX_STORED_CHARS = 1_500_000;
export const DEFAULT_TITLE = "New chat";
const MAX_TITLE = 48;

/** The title a session takes from its first user message. */
export function sessionTitle(messages: readonly PlaygroundMessage[]): string {
  const first = messages.find((message) => message.role === "user" && message.content.trim());
  if (!first) return DEFAULT_TITLE;
  const text = first.content.trim().replace(/\s+/g, " ");
  const characters = Array.from(text);
  return characters.length > MAX_TITLE ? `${characters.slice(0, MAX_TITLE - 1).join("")}…` : text;
}

function validMessage(value: unknown): value is PlaygroundMessage {
  if (!value || typeof value !== "object") return false;
  const message = value as Record<string, unknown>;
  return (
    (message.role === "user" || message.role === "assistant" || message.role === "tool") &&
    typeof message.content === "string"
  );
}

function validSession(value: unknown): value is PlaygroundSession {
  if (!value || typeof value !== "object") return false;
  const session = value as Record<string, unknown>;
  return (
    typeof session.id === "string" &&
    typeof session.title === "string" &&
    typeof session.model === "string" &&
    typeof session.createdAt === "number" &&
    typeof session.updatedAt === "number" &&
    Array.isArray(session.messages) &&
    session.messages.every(validMessage)
  );
}

/** Stored sessions, newest first; unreadable storage yields none. */
export function loadSessions(storage: StorageLike | null): PlaygroundSession[] {
  if (!storage) return [];
  try {
    const value: unknown = JSON.parse(storage.getItem(SESSIONS_KEY) ?? "[]");
    return Array.isArray(value)
      ? value.filter(validSession).sort((a, b) => b.updatedAt - a.updatedAt).slice(0, MAX_SESSIONS)
      : [];
  } catch {
    return [];
  }
}

function withoutImages(session: PlaygroundSession): PlaygroundSession {
  return {
    ...session,
    messages: session.messages.map((message) =>
      message.images?.length
        ? { ...message, images: undefined, content: `${message.content}\n[${message.images.length} image(s) removed]`.trim() }
        : message
    ),
  };
}

/**
 * The sessions trimmed to the storage budget: newest first, at most
 * MAX_SESSIONS of at most MAX_MESSAGES each; images go first (oldest
 * sessions first), then the oldest sessions.
 */
export function fitSessions(sessions: readonly PlaygroundSession[], maxChars = MAX_STORED_CHARS): PlaygroundSession[] {
  let fitted = [...sessions]
    .sort((a, b) => b.updatedAt - a.updatedAt)
    .slice(0, MAX_SESSIONS)
    .map((session) => ({ ...session, messages: session.messages.slice(-MAX_MESSAGES) }));
  const size = () => JSON.stringify(fitted).length;
  for (let index = fitted.length - 1; index >= 0 && size() > maxChars; index -= 1) {
    fitted[index] = withoutImages(fitted[index]);
  }
  while (fitted.length > 1 && size() > maxChars) fitted = fitted.slice(0, -1);
  return fitted;
}

/** Persist the sessions; returns what was kept. Never stores credentials. */
export function saveSessions(storage: StorageLike | null, sessions: readonly PlaygroundSession[]): PlaygroundSession[] {
  const fitted = fitSessions(sessions);
  if (!storage) return fitted;
  try {
    if (fitted.length === 0) storage.removeItem(SESSIONS_KEY);
    else storage.setItem(SESSIONS_KEY, JSON.stringify(fitted));
  } catch {
    // Storage full or blocked: the sessions stay in memory for this page.
  }
  return fitted;
}

/** Replace (or add) one session, stamping it as the newest. */
export function upsertSession(
  sessions: readonly PlaygroundSession[],
  session: PlaygroundSession,
  now: number
): PlaygroundSession[] {
  const next = { ...session, title: sessionTitle(session.messages), updatedAt: now };
  return [next, ...sessions.filter((item) => item.id !== session.id)];
}

export function browserStorage(): StorageLike | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    return null;
  }
}

export function newSessionId(): string {
  try {
    if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") return crypto.randomUUID();
  } catch {
    // Fall through to the time-based id.
  }
  return `s-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

/** Chat Completions messages for a conversation, with an optional system prompt. */
export function toApiMessages(system: string, messages: readonly PlaygroundMessage[]): Record<string, unknown>[] {
  const result: Record<string, unknown>[] = [];
  if (system.trim()) result.push({ role: "system", content: system });
  for (const message of messages) {
    if (message.role === "tool") {
      result.push({ role: "tool", tool_call_id: message.toolCallId ?? "", content: message.content });
    } else if (message.role === "assistant") {
      const calls = message.toolCalls ?? [];
      result.push({
        role: "assistant",
        content: calls.length && !message.content ? null : message.content,
        ...(calls.length
          ? {
              tool_calls: calls.map((call) => ({
                id: call.id,
                type: "function",
                function: { name: call.name, arguments: call.arguments },
              })),
            }
          : {}),
      });
    } else if (message.images?.length) {
      result.push({
        role: "user",
        content: [
          ...(message.content ? [{ type: "text", text: message.content }] : []),
          ...message.images.map((url) => ({ type: "image_url", image_url: { url } })),
        ],
      });
    } else {
      result.push({ role: "user", content: message.content });
    }
  }
  return result;
}

export interface PlaygroundParams {
  temperature: string;
  topP: string;
  maxTokens: string;
  reasoningEffort: string;
  tools: string;
  toolChoice: string;
}

export const defaultParams: PlaygroundParams = {
  temperature: "",
  topP: "",
  maxTokens: "",
  reasoningEffort: "",
  tools: "",
  toolChoice: "auto",
};

/** The optional request fields the controls set, or an error for invalid input. */
export function requestOptions(params: PlaygroundParams): { options: Record<string, unknown> } | { error: string } {
  const options: Record<string, unknown> = {};
  const number = (text: string, label: string, min: number, max: number, integer = false) => {
    if (!text.trim()) return undefined;
    const value = Number(text);
    if (!Number.isFinite(value) || value < min || value > max || (integer && !Number.isInteger(value))) {
      throw new Error(`${label} must be ${integer ? "a whole number" : "a number"} from ${min} to ${max}.`);
    }
    return value;
  };
  try {
    const temperature = number(params.temperature, "Temperature", 0, 2);
    const topP = number(params.topP, "Top P", 0, 1);
    const maxTokens = number(params.maxTokens, "Max tokens", 1, 10_000_000, true);
    if (temperature !== undefined) options.temperature = temperature;
    if (topP !== undefined) options.top_p = topP;
    if (maxTokens !== undefined) options.max_tokens = maxTokens;
  } catch (cause) {
    return { error: cause instanceof Error ? cause.message : "Invalid parameter." };
  }
  if (params.reasoningEffort) options.reasoning_effort = params.reasoningEffort;
  if (params.tools.trim()) {
    let tools: unknown;
    try {
      tools = JSON.parse(params.tools);
    } catch {
      return { error: "Tools must be valid JSON." };
    }
    if (
      !Array.isArray(tools) ||
      !tools.every(
        (tool: unknown) =>
          tool &&
          typeof tool === "object" &&
          (tool as { type?: unknown }).type === "function" &&
          typeof (tool as { function?: { name?: unknown } }).function?.name === "string"
      )
    ) {
      return { error: "Tools must be an array of function tools, each with a function name." };
    }
    if (tools.length) {
      options.tools = tools;
      options.tool_choice = params.toolChoice || "auto";
    }
  }
  return { options };
}
