import { useDashboardDialogs } from "./DashboardDialogs";
import { Icon } from "./Icon";
import { lazy, Suspense, useEffect, useRef, useState, type ChangeEvent, type FormEvent } from "react";
import {
  Button,
  Card,
  Disclosure,
  DisclosureContent,
  DisclosureSummary,
  EmptyState,
  Feedback,
  FieldLabel,
  LoadingStatus,
  PageTitle,
  SelectField,
  Surface,
  Tabs,
  TextArea,
  TextInput,
} from "./components";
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
        <li key={call.id || index} className="rounded border border-elevation-base-border bg-muted/30 p-2 text-sm">
          <span className="font-medium">Tool call: {call.name || "unnamed"}</span>
          {call.id && <span className="ms-2 font-mono text-xs text-ink-muted">{call.id}</span>}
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
    <li className="rounded border border-elevation-base-border p-3">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <strong className="text-sm">
          {heading}
          {message.role === "tool" && message.toolCallId && (
            <span className="ms-2 font-mono text-xs font-normal text-ink-muted">{message.toolCallId}</span>
          )}
        </strong>
        {message.metrics && <span className="text-xs text-ink-muted">{metricsLine(message)}</span>}
      </div>
      {message.reasoning && (
        <Disclosure className="mt-2 text-sm">
          <DisclosureSummary className="text-ink-muted">Reasoning</DisclosureSummary>
            <DisclosureContent><p className="mt-1 whitespace-pre-wrap break-words text-ink-muted">{message.reasoning}</p>
            </DisclosureContent>
          </Disclosure>
      )}
      {message.role === "tool" ? (
        <pre className="mt-2 overflow-x-auto whitespace-pre-wrap break-words font-mono text-xs">{message.content}</pre>
      ) : (
        message.content && <p className="mt-2 whitespace-pre-wrap break-words">{message.content}</p>
      )}
      {message.images && message.images.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-2">
          {message.images.map((url, index) => (
            <img key={index} src={url} alt={`Attachment ${index + 1}`} className="h-20 w-20 rounded border border-elevation-base-border object-cover" />
          ))}
        </div>
      )}
      {message.toolCalls && message.toolCalls.length > 0 && <ToolCallList calls={message.toolCalls} />}
    </li>
  );
}

export default function Playground() {
  const { askConfirmation } = useDashboardDialogs();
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

  async function newChat() {
    if (unsaved && !await askConfirmation("Discard the unsaved changes to this conversation?")) return;
    resetConversation();
  }

  async function openSession(id: string) {
    if (unsaved && !await askConfirmation("Discard the unsaved changes to this conversation?")) return;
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
    if (!await askConfirmation("Delete this saved conversation?")) return;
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
    if (!await askConfirmation("Copy this browser’s older conversations to the history of your current dashboard sign-in?")) return;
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
        <PageTitle>Playground</PageTitle>
        <p className="mt-1 text-sm text-ink-muted">
          Send chat, comparison and media requests through your configured gateway.
        </p>
      </div>
      <Card title="Connection">
        <div className="grid gap-4 md:grid-cols-2">
          <FieldLabel>
            API key
            <TextInput
              type="password"
              autoComplete="off"
              disabled={busy}
              value={key}
              onChange={(event) => changeKey(event.target.value)}
            />
          </FieldLabel>
          <FieldLabel>
            Model or combo
            <TextInput
              list="playground-models"
              disabled={busy}
              value={model}
              onChange={(event) => setModel(event.target.value)}
              placeholder="provider/model"
            />
          </FieldLabel>
          <datalist id="playground-models">
            {models.map((id) => (
              <option key={id} value={id} />
            ))}
          </datalist>
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-3">
          <Button variant="outline" loading={modelsLoading} disabled={busy || !key.trim()} onClick={() => void loadModels()}>
            {modelsLoading ? "Loading models…" : "Load available models"}
          </Button>
          {modelsMessage && (
            <p role="status" className="text-sm text-ink-muted">
              {modelsMessage}
            </p>
          )}
        </div>
        <p className="mt-2 text-sm text-ink-muted">
          The API key stays in this page&apos;s memory. Conversation history is saved under your dashboard sign-in.
        </p>
        <FieldLabel className="mt-3 flex items-center gap-2 text-sm">
          <TextInput type="checkbox" checked={stream} disabled={busy} onChange={(event) => setStream(event.target.checked)} />{" "}
          Stream responses
        </FieldLabel>
      </Card>

      <Tabs<Mode> label="Playground modes" items={modes} value={mode} onValueChange={setMode} disabled={busy}>
        {(mode === "chat" || mode === "compare") && (
          <Disclosure className="rounded border border-elevation-base-border bg-elevation-base-surface p-4">
            <DisclosureSummary className="font-semibold">Parameters</DisclosureSummary>
              <DisclosureContent><div className="mt-4 grid gap-4 md:grid-cols-2">
              <FieldLabel className="block text-sm md:col-span-2">
                System prompt
                <TextArea rows={3} disabled={busy} value={system} onChange={(event) => setSystem(event.target.value)} />
              </FieldLabel>
              <FieldLabel className="block text-sm">
                Temperature
                <TextInput inputMode="decimal" placeholder="Provider default" disabled={busy} value={params.temperature} onChange={(event) => setParam("temperature", event.target.value)} />
              </FieldLabel>
              <FieldLabel className="block text-sm">
                Top P
                <TextInput inputMode="decimal" placeholder="Provider default" disabled={busy} value={params.topP} onChange={(event) => setParam("topP", event.target.value)} />
              </FieldLabel>
              <FieldLabel className="block text-sm">
                Max tokens
                <TextInput inputMode="numeric" placeholder="Provider default" disabled={busy} value={params.maxTokens} onChange={(event) => setParam("maxTokens", event.target.value)} />
              </FieldLabel>
              <FieldLabel className="block text-sm">
                Reasoning effort
                <SelectField disabled={busy} value={params.reasoningEffort} onChange={(event) => setParam("reasoningEffort", event.target.value)}>
                  <option value="">Provider default</option>
                  <option value="none">None</option>
                  <option value="minimal">Minimal</option>
                  <option value="low">Low</option>
                  <option value="medium">Medium</option>
                  <option value="high">High</option>
                </SelectField>
              </FieldLabel>
              <FieldLabel className="block text-sm md:col-span-2">
                Tools (JSON)
                <TextArea
                  className="font-mono text-xs"
                  rows={params.tools ? 8 : 2}
                  disabled={busy}
                  value={params.tools}
                  placeholder="An array of function tools; leave blank to send none"
                  onChange={(event) => setParam("tools", event.target.value)}
                />
              </FieldLabel>
              <div className="flex flex-wrap items-end gap-3">
                <Button variant="outline" disabled={busy} onClick={() => setParam("tools", exampleTools)}>
                  Insert example tool
                </Button>
              </div>
              <FieldLabel className="block text-sm">
                Tool choice
                <SelectField disabled={busy || !params.tools.trim()} value={params.toolChoice} onChange={(event) => setParam("toolChoice", event.target.value)}>
                  <option value="auto">Auto</option>
                  <option value="required">Required</option>
                  <option value="none">None</option>
                </SelectField>
              </FieldLabel>
            </div>
              </DisclosureContent>
            </Disclosure>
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
                history.loading
                  ? <LoadingStatus>Loading history…</LoadingStatus>
                  : <EmptyState>No saved conversations.</EmptyState>
              ) : (
                <ul className="space-y-1" aria-label="Saved conversations">
                  {history.sessions.map((session) => (
                    <li key={session.id} className="flex items-center gap-1">
                      <Button variant="secondary" aria-pressed={session.id === activeId}
                        type="button"
                        disabled={busy}
                        aria-current={session.id === activeId ? "true" : undefined}
                        onClick={() => void openSession(session.id)}
                        className="min-w-0 flex-1 truncate text-start"
                        title={session.model ? `${session.title} (${session.model})` : session.title}
                      >
                        {session.title}
                      </Button>
                      <Button variant="ghost" size="sm"
                        type="button"
                        disabled={busy}
                        aria-label={`Delete conversation ${session.title}`}
                        onClick={() => void deleteSession(session)}
                      >
                        <Icon name="delete" />
                      </Button>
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
              {historyNotice && <p role="status" className="mt-2 text-sm text-ink-muted">{historyNotice}</p>}
              {history.error && <Feedback as="p" role="alert" className="mt-2">{history.error}</Feedback>}
            </Card>
            <Card
              title="Conversation"
              action={
                <Button variant="outline" disabled={busy || messages.length === 0} onClick={clearConversation}>
                  Clear
                </Button>
              }
            >
              {historyError && <Feedback as="p" role="alert" className="mb-3">{historyError}</Feedback>}
              {unsaved && historyError && (
                <div className="mb-3 flex flex-wrap gap-2">
                  <Button variant="outline" disabled={busy} onClick={() => void retrySave(false)}>Retry save</Button>
                  {canSaveAsNew && (
                    <Button variant="outline" disabled={busy} onClick={() => void retrySave(true)}>Save as new chat</Button>
                  )}
                </div>
              )}
              {messages.length === 0 ? (
                <p className="text-sm text-ink-muted">Your conversation will appear here.</p>
              ) : (
                <ol className="space-y-4" aria-label="Conversation">
                  {messages.map((message, index) => (
                    <MessageView key={index} message={message} />
                  ))}
                </ol>
              )}
              {partial && (partial.content || partial.reasoning || partial.toolCalls.length > 0) && (
                <Surface className="mt-4 p-3">
                  <strong className="text-sm">Assistant (partial)</strong>
                  {partial.reasoning && (
                    <p className="mt-2 whitespace-pre-wrap break-words text-sm text-ink-muted">{partial.reasoning}</p>
                  )}
                  {partial.content && <p className="mt-2 whitespace-pre-wrap break-words">{partial.content}</p>}
                  {partial.toolCalls.length > 0 && <ToolCallList calls={partial.toolCalls} />}
                </Surface>
              )}
              {pending.length > 0 && (
                <Surface className="mt-4 space-y-3 p-3">
                  <p className="text-sm font-medium">The assistant asked for tools. Enter each result to continue.</p>
                  {pending.map((call, index) => (
                    <FieldLabel key={call.id || index} className="block text-sm">
                      Result for {call.name || "tool"} {call.id && <span className="font-mono text-xs text-ink-muted">({call.id})</span>}
                      <TextArea
                        className="font-mono text-xs"
                        rows={3}
                        value={toolResults[call.id] ?? ""}
                        onChange={(event) => setToolResults((current) => ({ ...current, [call.id]: event.target.value }))}
                      />
                    </FieldLabel>
                  ))}
                  <Button variant="outline" onClick={sendToolResults}>
                    Send tool results
                  </Button>
                </Surface>
              )}
              {error && (
                <Feedback as="p" role="alert" className="mt-4">
                  {error}
                </Feedback>
              )}
              <form onSubmit={(event) => void send(event)} className="mt-4 space-y-3">
                <FieldLabel className="block">
                  Message
                  <TextArea rows={4} disabled={busy} value={prompt} onChange={(event) => setPrompt(event.target.value)} />
                </FieldLabel>
                {(attachments.images.length > 0 || attachments.files.length > 0) && (
                  <ul className="flex flex-wrap gap-2" aria-label="Attachments">
                    {[...attachments.images.map((image) => image.name), ...attachments.files.map((file) => file.name)].map(
                      (name, index) => (
                        <li key={`${name}-${index}`} className="rounded border border-elevation-base-border px-2 py-1 text-xs">
                          {name}
                        </li>
                      )
                    )}
                    <li>
                      <Button variant="ghost" size="sm"
                        type="button"
                        disabled={busy}
                        onClick={() => setAttachments(noAttachments)}
                      >
                        Remove attachments
                      </Button>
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
                  <FieldLabel className="inline-flex min-h-10 cursor-pointer items-center gap-2 rounded border border-elevation-base-border px-3 py-2 text-sm hover:bg-muted/50">
                    <Icon name="attach_file" />
                    Attach files
                    <TextInput
                      className="sr-only"
                      type="file"
                      multiple
                      accept="image/*,text/*,.json,.md,.csv,.ts,.tsx,.js,.py,.rs,.go,.yaml,.yml,.toml,.xml,.log"
                      disabled={busy}
                      onChange={(event) => void attach(event)}
                    />
                  </FieldLabel>
                </div>
              </form>
            </Card>
          </div>
        )}

        {mode === "compare" && (
          <Suspense fallback={<LoadingStatus>Loading…</LoadingStatus>}>
            <PlaygroundCompare apiKey={key} primaryModel={model} system={system} params={params} stream={stream} />
          </Suspense>
        )}

        {mode !== "chat" && mode !== "compare" && (
          <Suspense fallback={<LoadingStatus>Loading…</LoadingStatus>}>
            <PlaygroundMedia key={mode} kind={mode} apiKey={key} model={model} />
          </Suspense>
        )}
      </Tabs>
    </section>
  );
}
