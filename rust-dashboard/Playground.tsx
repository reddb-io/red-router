import { lazy, Suspense, useEffect, useRef, useState, type ChangeEvent, type FormEvent } from "react";
import { Button, Card } from "./components";
import {
  defaultParams,
  newSessionId,
  requestOptions,
  sessionTitle,
  toApiMessages,
  type PlaygroundMessage,
  type PlaygroundParams,
} from "./playgroundSessions";
import {
  getConversation, HistoryError, type ConversationDraft, type ConversationSummary,
} from "./api/playgroundHistory";
import { historyMessage, usePlaygroundHistory } from "./usePlaygroundHistory";
import {
  readChatCompletion,
  readChatCompletionStream,
  type PlaygroundCompletion,
  type PlaygroundToolCall,
} from "./playgroundStream";
import type { MediaKind } from "./PlaygroundMedia";

export { readChatStream } from "./playgroundStream";

const PlaygroundCompare = lazy(() => import("./PlaygroundCompare"));
const PlaygroundMedia = lazy(() => import("./PlaygroundMedia"));

export type Mode = "chat" | "compare" | MediaKind;

const modes: readonly { id: Mode; label: string }[] = [
  { id: "chat", label: "Chat" },
  { id: "compare", label: "Compare" },
  { id: "image", label: "Image" },
  { id: "speech", label: "Speech" },
  { id: "transcription", label: "Transcription" },
  { id: "embeddings", label: "Embeddings" },
];

const mediaProviderKinds: Record<string, MediaKind> = {
  image: "image",
  tts: "speech",
  stt: "transcription",
  transcription: "transcription",
  embedding: "embeddings",
};

/** The mode a legacy media-providers deep link opens (chat otherwise). */
export function playgroundModeFromPath(path: string): Mode {
  const match = /\/media-providers\/([^/?#]+)/.exec(path);
  return (match && mediaProviderKinds[match[1]]) || "chat";
}

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const MAX_IMAGES = 4;
const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
const MAX_TEXT_BYTES = 200 * 1024;

const exampleTools = JSON.stringify(
  [
    {
      type: "function",
      function: {
        name: "get_weather",
        description: "Get the current weather for a city.",
        parameters: {
          type: "object",
          properties: { city: { type: "string", description: "City name" } },
          required: ["city"],
        },
      },
    },
  ],
  null,
  2
);

interface Attachments {
  images: { name: string; url: string }[];
  files: { name: string; text: string }[];
}

const noAttachments: Attachments = { images: [], files: [] };

/** The user turn text with attached text files appended as fenced blocks. */
export function composeUserContent(prompt: string, files: Attachments["files"]): string {
  const blocks = files.map((file) => `Attached file ${file.name}:\n\`\`\`\n${file.text}\n\`\`\``);
  return [prompt.trim(), ...blocks].filter(Boolean).join("\n\n");
}

/** Tool calls of the last assistant turn that still wait for a tool result. */
export function pendingToolCalls(messages: readonly PlaygroundMessage[]): PlaygroundToolCall[] {
  const last = messages[messages.length - 1];
  return last?.role === "assistant" ? (last.toolCalls ?? []) : [];
}

function prettyArguments(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}

function readDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => (typeof reader.result === "string" ? resolve(reader.result) : reject(new Error("Unreadable file.")));
    reader.onerror = () => reject(new Error(`Could not read ${file.name}.`));
    reader.readAsDataURL(file);
  });
}

async function errorMessage(response: Response): Promise<string> {
  const result: unknown = await response.json().catch(() => null);
  const error = result && typeof result === "object" ? (result as { error?: unknown }).error : null;
  const detail =
    error && typeof error === "object" ? (error as { message?: unknown }).message : typeof error === "string" ? error : null;
  return typeof detail === "string" ? detail : `Request failed (${response.status}).`;
}

function metricsLine(message: PlaygroundMessage): string {
  const metrics = message.metrics;
  if (!metrics) return "";
  return [
    metrics.model,
    `${metrics.latencyMs} ms`,
    metrics.firstTokenMs !== undefined ? `first token ${metrics.firstTokenMs} ms` : "",
    metrics.promptTokens !== undefined ? `${metrics.promptTokens} in` : "",
    metrics.completionTokens !== undefined ? `${metrics.completionTokens} out` : "",
  ]
    .filter(Boolean)
    .join(" · ");
}

function ToolCallList({ calls }: { calls: readonly PlaygroundToolCall[] }) {
  return (
    <ul className="mt-2 space-y-2" aria-label="Tool calls">
      {calls.map((call, index) => (
        <li key={call.id || index} className="rounded border border-border bg-muted/30 p-2 text-sm">
          <span className="font-medium">Tool call: {call.name || "unnamed"}</span>
          {call.id && <span className="ms-2 font-mono text-xs text-text-muted">{call.id}</span>}
          <pre className="mt-1 overflow-x-auto whitespace-pre-wrap break-words font-mono text-xs">
            {prettyArguments(call.arguments)}
          </pre>
        </li>
      ))}
    </ul>
  );
}

function MessageView({ message }: { message: PlaygroundMessage }) {
  const heading = message.role === "user" ? "You" : message.role === "assistant" ? "Assistant" : "Tool result";
  return (
    <li className="rounded border border-border p-3">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <strong className="text-sm">
          {heading}
          {message.role === "tool" && message.toolCallId && (
            <span className="ms-2 font-mono text-xs font-normal text-text-muted">{message.toolCallId}</span>
          )}
        </strong>
        {message.metrics && <span className="text-xs text-text-muted">{metricsLine(message)}</span>}
      </div>
      {message.reasoning && (
        <details className="mt-2 text-sm">
          <summary className="cursor-pointer text-text-muted">Reasoning</summary>
          <p className="mt-1 whitespace-pre-wrap break-words text-text-muted">{message.reasoning}</p>
        </details>
      )}
      {message.role === "tool" ? (
        <pre className="mt-2 overflow-x-auto whitespace-pre-wrap break-words font-mono text-xs">{message.content}</pre>
      ) : (
        message.content && <p className="mt-2 whitespace-pre-wrap break-words">{message.content}</p>
      )}
      {message.images && message.images.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-2">
          {message.images.map((url, index) => (
            <img key={index} src={url} alt={`Attachment ${index + 1}`} className="h-20 w-20 rounded border border-border object-cover" />
          ))}
        </div>
      )}
      {message.toolCalls && message.toolCalls.length > 0 && <ToolCallList calls={message.toolCalls} />}
    </li>
  );
}

export default function Playground() {
  const [key, setKey] = useState("");
  const [model, setModel] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsMessage, setModelsMessage] = useState("");
  const [mode, setMode] = useState<Mode>(() =>
    playgroundModeFromPath(typeof window === "undefined" ? "" : window.location.pathname)
  );
  const [stream, setStream] = useState(true);
  const [system, setSystem] = useState("");
  const [params, setParams] = useState<PlaygroundParams>(defaultParams);
  const history = usePlaygroundHistory(mode === "chat");
  const [active, setActive] = useState<Pick<ConversationSummary, "id" | "title" | "version"> | null>(null);
  const [unsaved, setUnsaved] = useState<ConversationDraft | null>(null);
  const [historyError, setHistoryError] = useState("");
  const [historyNotice, setHistoryNotice] = useState("");
  const [canSaveAsNew, setCanSaveAsNew] = useState(false);
  const activeId = unsaved?.id ?? active?.id;
  const [messages, setMessages] = useState<PlaygroundMessage[]>([]);
  const [prompt, setPrompt] = useState("");
  const [attachments, setAttachments] = useState<Attachments>(noAttachments);
  const [toolResults, setToolResults] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [partial, setPartial] = useState<PlaygroundCompletion | null>(null);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const modelsRequest = useRef<AbortController | null>(null);
  const openRequest = useRef<AbortController | null>(null);

  useEffect(
    () => () => {
      request.current?.abort();
      modelsRequest.current?.abort();
      openRequest.current?.abort();
    },
    []
  );

  function changeKey(value: string) {
    modelsRequest.current?.abort();
    modelsRequest.current = null;
    setModelsLoading(false);
    setModels([]);
    setModelsMessage("");
    setKey(value);
  }

  function setParam(name: keyof PlaygroundParams, value: string) {
    setParams((current) => ({ ...current, [name]: value }));
  }

  async function loadModels() {
    if (!key.trim() || modelsRequest.current) return;
    const controller = new AbortController();
    modelsRequest.current = controller;
    setModelsLoading(true);
    setModelsMessage("");
    setModels([]);
    try {
      const response = await fetch("/v1/models", {
        headers: { Authorization: `Bearer ${key.trim()}`, Accept: "application/json" },
        cache: "no-store",
        signal: controller.signal,
      });
      const body: unknown = await response.json().catch(() => null);
      if (!response.ok) {
        const detail =
          body && typeof body === "object" && "error" in body
            ? (body as { error?: { message?: unknown } }).error?.message
            : null;
        throw new Error(typeof detail === "string" ? detail : `Could not load models (${response.status}).`);
      }
      const data = body && typeof body === "object" && "data" in body ? (body as { data?: unknown }).data : null;
      if (!Array.isArray(data)) throw new Error("Invalid model list response.");
      const ids = [
        ...new Set(
          data.flatMap((item: unknown) => {
            if (!item || typeof item !== "object" || !("id" in item)) return [];
            const id = (item as { id?: unknown }).id;
            return typeof id === "string" && id.trim() ? [id] : [];
          })
        ),
      ].sort((a, b) => a.localeCompare(b));
      if (controller.signal.aborted) return;
      setModels(ids);
      setModelsMessage(
        ids.length
          ? `${ids.length} models available to this key.`
          : "No models were listed for this key. You can still enter a model or combo manually."
      );
    } catch (cause) {
      if (!controller.signal.aborted) setModelsMessage(cause instanceof Error ? cause.message : "Could not load models.");
    } finally {
      if (modelsRequest.current === controller) {
        modelsRequest.current = null;
        setModelsLoading(false);
      }
    }
  }

  async function persist(draft: ConversationDraft) {
    setUnsaved(draft);
    setHistoryError("");
    setCanSaveAsNew(false);
    try {
      const saved = await history.save(draft);
      setActive({ id: saved.id, title: saved.title, version: saved.version });
      setUnsaved(null);
    } catch (cause) {
      setHistoryError(historyMessage(cause));
      setCanSaveAsNew(cause instanceof HistoryError && (cause.status === 409 || (cause.status === 404 && !!draft.version)));
    }
  }

  async function retrySave(asNew: boolean) {
    if (!unsaved || busy) return;
    setBusy(true);
    try {
      await persist(asNew ? { ...unsaved, id: newSessionId(), version: undefined } : unsaved);
    } finally {
      setBusy(false);
    }
  }

  /** Send the conversation with the added turns; on failure the added turns are withdrawn. */
  async function complete(base: PlaygroundMessage[], added: PlaygroundMessage[]) {
    const next = [...base, ...added];
    if (request.current || !key.trim() || !model.trim()) return;
    const options = requestOptions(params);
    if ("error" in options) {
      setError(options.error);
      return;
    }
    const id = activeId ?? newSessionId();
    const sessionModel = model.trim();
    setMessages(next);
    const controller = new AbortController();
    request.current = controller;
    setBusy(true);
    setError("");
    setPartial(null);
    const started = performance.now();
    const timing: { firstTokenMs?: number } = {};
    try {
      const response = await fetch("/v1/chat/completions", {
        method: "POST",
        headers: { "Content-Type": "application/json", Authorization: `Bearer ${key.trim()}` },
        body: JSON.stringify({ model: sessionModel, messages: toApiMessages(system, next), stream, ...options.options }),
        signal: controller.signal,
      });
      if (!response.ok) throw new Error(await errorMessage(response));
      const completion = stream
        ? await readChatCompletionStream(response, (update) => {
            timing.firstTokenMs ??= Math.round(performance.now() - started);
            setPartial(update);
          })
        : readChatCompletion(await response.json().catch(() => null));
      if (!completion.content && completion.toolCalls.length === 0) {
        throw new Error("The response did not contain text.");
      }
      const assistant: PlaygroundMessage = {
        role: "assistant",
        content: completion.content,
        ...(completion.reasoning ? { reasoning: completion.reasoning } : {}),
        ...(completion.toolCalls.length ? { toolCalls: completion.toolCalls } : {}),
        metrics: {
          model: sessionModel,
          latencyMs: Math.round(performance.now() - started),
          firstTokenMs: timing.firstTokenMs,
          promptTokens: completion.usage?.promptTokens,
          completionTokens: completion.usage?.completionTokens,
        },
      };
      const turns = [...next, assistant];
      setMessages(turns);
      setToolResults({});
      setPartial(null);
      request.current = null;
      await persist({
        id,
        title: unsaved?.title ?? active?.title ?? sessionTitle(turns),
        model: sessionModel,
        system,
        messages: turns,
        version: unsaved ? unsaved.version : active?.version,
      });
      return true;
    } catch (cause) {
      setError(controller.signal.aborted ? "Request cancelled." : cause instanceof Error ? cause.message : "Request failed.");
      setPartial(null);
      setMessages(base);
      return false;
    } finally {
      if (request.current === controller) request.current = null;
      setBusy(false);
    }
  }

  async function send(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const content = composeUserContent(prompt, attachments.files);
    if (busy || !key.trim() || !model.trim() || (!content && attachments.images.length === 0)) return;
    const user: PlaygroundMessage = {
      role: "user",
      content,
      ...(attachments.images.length ? { images: attachments.images.map((image) => image.url) } : {}),
    };
    const sent = await complete(messages, [user]);
    if (sent) {
      setPrompt("");
      setAttachments(noAttachments);
    }
  }

  function sendToolResults() {
    const calls = pendingToolCalls(messages);
    if (!calls.length) return;
    const results: PlaygroundMessage[] = calls.map((call) => ({
      role: "tool",
      toolCallId: call.id,
      content: toolResults[call.id] ?? "",
    }));
    void complete(messages, results);
  }

  async function attach(event: ChangeEvent<HTMLInputElement>) {
    const files = [...(event.target.files ?? [])];
    event.target.value = "";
    setError("");
    const next: Attachments = { images: [...attachments.images], files: [...attachments.files] };
    for (const file of files) {
      try {
        if (file.type.startsWith("image/")) {
          if (next.images.length >= MAX_IMAGES) throw new Error(`Attach at most ${MAX_IMAGES} images.`);
          if (file.size > MAX_IMAGE_BYTES) throw new Error(`${file.name} is larger than 5 MiB.`);
          next.images.push({ name: file.name, url: await readDataUrl(file) });
        } else {
          if (file.size > MAX_TEXT_BYTES) throw new Error(`${file.name} is larger than 200 KiB.`);
          const text = await file.text();
          if (text.includes("\u0000")) throw new Error(`${file.name} is not a text file.`);
          next.files.push({ name: file.name, text });
        }
      } catch (cause) {
        setError(cause instanceof Error ? cause.message : "Could not attach the file.");
      }
    }
    setAttachments(next);
  }

  function resetConversation() {
    setActive(null);
    setUnsaved(null);
    setHistoryError("");
    setCanSaveAsNew(false);
    setMessages([]);
    setToolResults({});
    setError("");
  }

  function newChat() {
    if (unsaved && !window.confirm("Discard the unsaved changes to this conversation?")) return;
    resetConversation();
  }

  async function openSession(id: string) {
    if (unsaved && !window.confirm("Discard the unsaved changes to this conversation?")) return;
    const controller = new AbortController();
    openRequest.current = controller;
    setBusy(true);
    try {
      const session = await getConversation(id, controller.signal);
      resetConversation();
      setActive({ id: session.id, title: session.title, version: session.version });
      setMessages(session.messages);
      setModel(session.model);
      setSystem(session.system ?? "");
    } catch (cause) {
      if (!controller.signal.aborted) setHistoryError(historyMessage(cause));
    } finally {
      openRequest.current = null;
      setBusy(false);
    }
  }

  async function deleteSession(session: Pick<ConversationSummary, "id" | "version">) {
    if (!window.confirm("Delete this saved conversation?")) return;
    setBusy(true);
    setHistoryError("");
    try {
      await history.remove(session);
      if (session.id === activeId) resetConversation();
    } catch (cause) {
      setHistoryError(historyMessage(cause));
    } finally {
      setBusy(false);
    }
  }

  function clearConversation() {
    if (active && active.id === activeId) void deleteSession(active);
    else newChat();
  }

  async function importConversations() {
    if (!window.confirm("Copy this browser’s older conversations to the history of your current dashboard sign-in?")) return;
    setBusy(true);
    setHistoryNotice("");
    try {
      const { imported, failed } = await history.importLegacy();
      setHistoryNotice(`Imported ${imported} conversations.${failed ? ` ${failed} could not be imported.` : ""}`);
    } finally {
      setBusy(false);
    }
  }

  const pending = busy ? [] : pendingToolCalls(messages);

  return (
    <section className="space-y-6 p-6">
      <div>
        <h1 className="text-2xl font-semibold">Playground</h1>
        <p className="mt-1 text-sm text-text-muted">
          Send chat, comparison and media requests through your configured gateway.
        </p>
      </div>
      <Card title="Connection">
        <div className="grid gap-4 md:grid-cols-2">
          <label>
            API key
            <input
              className={inputClass}
              type="password"
              autoComplete="off"
              disabled={busy}
              value={key}
              onChange={(event) => changeKey(event.target.value)}
            />
          </label>
          <label>
            Model or combo
            <input
              className={inputClass}
              list="playground-models"
              disabled={busy}
              value={model}
              onChange={(event) => setModel(event.target.value)}
              placeholder="provider/model"
            />
          </label>
          <datalist id="playground-models">
            {models.map((id) => (
              <option key={id} value={id} />
            ))}
          </datalist>
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-3">
          <Button variant="outline" disabled={busy || modelsLoading || !key.trim()} onClick={() => void loadModels()}>
            {modelsLoading ? "Loading models…" : "Load available models"}
          </Button>
          {modelsMessage && (
            <p role="status" className="text-sm text-text-muted">
              {modelsMessage}
            </p>
          )}
        </div>
        <p className="mt-2 text-sm text-text-muted">
          The API key stays in this page&apos;s memory. Conversation history is saved under your dashboard sign-in.
        </p>
        <label className="mt-3 flex items-center gap-2 text-sm">
          <input type="checkbox" checked={stream} disabled={busy} onChange={(event) => setStream(event.target.checked)} />{" "}
          Stream responses
        </label>
      </Card>

      <div role="tablist" aria-label="Playground modes" className="flex flex-wrap gap-2">
        {modes.map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={mode === item.id}
            disabled={busy}
            onClick={() => setMode(item.id)}
            className={`rounded-lg border px-3 py-2 text-sm font-medium transition-colors ${
              mode === item.id
                ? "border-primary bg-primary/10 text-foreground"
                : "border-border text-ink-muted hover:bg-foreground/8 hover:text-foreground"
            }`}
          >
            {item.label}
          </button>
        ))}
      </div>

      {(mode === "chat" || mode === "compare") && (
        <details className="rounded border border-border bg-surface p-4">
          <summary className="cursor-pointer font-semibold">Parameters</summary>
          <div className="mt-4 grid gap-4 md:grid-cols-2">
            <label className="block text-sm md:col-span-2">
              System prompt
              <textarea className={inputClass} rows={3} disabled={busy} value={system} onChange={(event) => setSystem(event.target.value)} />
            </label>
            <label className="block text-sm">
              Temperature
              <input className={inputClass} inputMode="decimal" placeholder="Provider default" disabled={busy} value={params.temperature} onChange={(event) => setParam("temperature", event.target.value)} />
            </label>
            <label className="block text-sm">
              Top P
              <input className={inputClass} inputMode="decimal" placeholder="Provider default" disabled={busy} value={params.topP} onChange={(event) => setParam("topP", event.target.value)} />
            </label>
            <label className="block text-sm">
              Max tokens
              <input className={inputClass} inputMode="numeric" placeholder="Provider default" disabled={busy} value={params.maxTokens} onChange={(event) => setParam("maxTokens", event.target.value)} />
            </label>
            <label className="block text-sm">
              Reasoning effort
              <select className={inputClass} disabled={busy} value={params.reasoningEffort} onChange={(event) => setParam("reasoningEffort", event.target.value)}>
                <option value="">Provider default</option>
                <option value="none">None</option>
                <option value="minimal">Minimal</option>
                <option value="low">Low</option>
                <option value="medium">Medium</option>
                <option value="high">High</option>
              </select>
            </label>
            <label className="block text-sm md:col-span-2">
              Tools (JSON)
              <textarea
                className={`${inputClass} font-mono text-xs`}
                rows={params.tools ? 8 : 2}
                disabled={busy}
                value={params.tools}
                placeholder="An array of function tools; leave blank to send none"
                onChange={(event) => setParam("tools", event.target.value)}
              />
            </label>
            <div className="flex flex-wrap items-end gap-3">
              <Button variant="outline" disabled={busy} onClick={() => setParam("tools", exampleTools)}>
                Insert example tool
              </Button>
            </div>
            <label className="block text-sm">
              Tool choice
              <select className={inputClass} disabled={busy || !params.tools.trim()} value={params.toolChoice} onChange={(event) => setParam("toolChoice", event.target.value)}>
                <option value="auto">Auto</option>
                <option value="required">Required</option>
                <option value="none">None</option>
              </select>
            </label>
          </div>
        </details>
      )}

      {mode === "chat" && (
        <div className="grid gap-6 lg:grid-cols-[16rem_1fr]">
          <Card
            title="History"
            action={
              <Button variant="outline" disabled={busy} onClick={newChat}>
                New chat
              </Button>
            }
          >
            {history.sessions.length === 0 ? (
              <p className="text-sm text-text-muted">{history.loading ? "Loading history…" : "No saved conversations."}</p>
            ) : (
              <ul className="space-y-1" aria-label="Saved conversations">
                {history.sessions.map((session) => (
                  <li key={session.id} className="flex items-center gap-1">
                    <button
                      type="button"
                      disabled={busy}
                      aria-current={session.id === activeId ? "true" : undefined}
                      onClick={() => void openSession(session.id)}
                      className={`min-w-0 flex-1 truncate rounded px-2 py-1.5 text-start text-sm ${
                        session.id === activeId ? "bg-primary/10 font-medium" : "hover:bg-muted/50"
                      }`}
                      title={session.model ? `${session.title} (${session.model})` : session.title}
                    >
                      {session.title}
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      aria-label={`Delete conversation ${session.title}`}
                      onClick={() => void deleteSession(session)}
                      className="rounded p-1 text-text-muted hover:bg-muted/50"
                    >
                      <span className="material-symbols-outlined text-base leading-none" aria-hidden="true">
                        delete
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
            <div className="mt-3 flex flex-wrap gap-2">
              <Button variant="ghost" disabled={busy || history.loading} onClick={() => void history.load()}>
                Refresh history
              </Button>
              {history.cursor && (
                <Button variant="ghost" disabled={busy || history.loading} onClick={() => void history.load(history.cursor)}>
                  Load more
                </Button>
              )}
              {history.legacyCount > 0 && (
                <Button variant="outline" disabled={busy} onClick={() => void importConversations()}>
                  Import browser history
                </Button>
              )}
            </div>
            {historyNotice && <p role="status" className="mt-2 text-sm text-text-muted">{historyNotice}</p>}
            {history.error && <p role="alert" className="mt-2 text-sm text-error">{history.error}</p>}
          </Card>
          <Card
            title="Conversation"
            action={
              <Button variant="outline" disabled={busy || messages.length === 0} onClick={clearConversation}>
                Clear
              </Button>
            }
          >
            {historyError && <p role="alert" className="mb-3 text-sm text-error">{historyError}</p>}
            {unsaved && historyError && (
              <div className="mb-3 flex flex-wrap gap-2">
                <Button variant="outline" disabled={busy} onClick={() => void retrySave(false)}>Retry save</Button>
                {canSaveAsNew && (
                  <Button variant="outline" disabled={busy} onClick={() => void retrySave(true)}>Save as new chat</Button>
                )}
              </div>
            )}
            {messages.length === 0 ? (
              <p className="text-sm text-text-muted">Your conversation will appear here.</p>
            ) : (
              <ol className="space-y-4" aria-label="Conversation">
                {messages.map((message, index) => (
                  <MessageView key={index} message={message} />
                ))}
              </ol>
            )}
            {partial && (partial.content || partial.reasoning || partial.toolCalls.length > 0) && (
              <div className="mt-4 rounded border border-border p-3">
                <strong className="text-sm">Assistant (partial)</strong>
                {partial.reasoning && (
                  <p className="mt-2 whitespace-pre-wrap break-words text-sm text-text-muted">{partial.reasoning}</p>
                )}
                {partial.content && <p className="mt-2 whitespace-pre-wrap break-words">{partial.content}</p>}
                {partial.toolCalls.length > 0 && <ToolCallList calls={partial.toolCalls} />}
              </div>
            )}
            {pending.length > 0 && (
              <div className="mt-4 space-y-3 rounded border border-border p-3">
                <p className="text-sm font-medium">The assistant asked for tools. Enter each result to continue.</p>
                {pending.map((call, index) => (
                  <label key={call.id || index} className="block text-sm">
                    Result for {call.name || "tool"} {call.id && <span className="font-mono text-xs text-text-muted">({call.id})</span>}
                    <textarea
                      className={`${inputClass} font-mono text-xs`}
                      rows={3}
                      value={toolResults[call.id] ?? ""}
                      onChange={(event) => setToolResults((current) => ({ ...current, [call.id]: event.target.value }))}
                    />
                  </label>
                ))}
                <Button variant="outline" onClick={sendToolResults}>
                  Send tool results
                </Button>
              </div>
            )}
            {error && (
              <p role="alert" className="mt-4 text-sm text-error">
                {error}
              </p>
            )}
            <form onSubmit={(event) => void send(event)} className="mt-4 space-y-3">
              <label className="block">
                Message
                <textarea className={inputClass} rows={4} disabled={busy} value={prompt} onChange={(event) => setPrompt(event.target.value)} />
              </label>
              {(attachments.images.length > 0 || attachments.files.length > 0) && (
                <ul className="flex flex-wrap gap-2" aria-label="Attachments">
                  {[...attachments.images.map((image) => image.name), ...attachments.files.map((file) => file.name)].map(
                    (name, index) => (
                      <li key={`${name}-${index}`} className="rounded border border-border px-2 py-1 text-xs">
                        {name}
                      </li>
                    )
                  )}
                  <li>
                    <button
                      type="button"
                      className="rounded px-2 py-1 text-xs text-text-muted hover:bg-muted/50"
                      disabled={busy}
                      onClick={() => setAttachments(noAttachments)}
                    >
                      Remove attachments
                    </button>
                  </li>
                </ul>
              )}
              <div className="flex flex-wrap items-center gap-2">
                <Button type="submit" disabled={busy || !key.trim() || !model.trim() || (!prompt.trim() && attachments.images.length === 0 && attachments.files.length === 0)}>
                  Send
                </Button>
                {busy && request.current && (
                  <Button variant="outline" onClick={() => request.current?.abort()}>
                    Cancel
                  </Button>
                )}
                <label className="inline-flex min-h-10 cursor-pointer items-center gap-2 rounded border border-border px-3 py-2 text-sm hover:bg-muted/50">
                  <span className="material-symbols-outlined text-base leading-none" aria-hidden="true">
                    attach_file
                  </span>
                  Attach files
                  <input
                    className="sr-only"
                    type="file"
                    multiple
                    accept="image/*,text/*,.json,.md,.csv,.ts,.tsx,.js,.py,.rs,.go,.yaml,.yml,.toml,.xml,.log"
                    disabled={busy}
                    onChange={(event) => void attach(event)}
                  />
                </label>
              </div>
            </form>
          </Card>
        </div>
      )}

      {mode === "compare" && (
        <Suspense fallback={<p className="text-sm text-text-muted">Loading…</p>}>
          <PlaygroundCompare apiKey={key} primaryModel={model} system={system} params={params} stream={stream} />
        </Suspense>
      )}

      {mode !== "chat" && mode !== "compare" && (
        <Suspense fallback={<p className="text-sm text-text-muted">Loading…</p>}>
          <PlaygroundMedia key={mode} kind={mode} apiKey={key} model={model} />
        </Suspense>
      )}
    </section>
  );
}
