import { useEffect, useRef, useState } from "react";
import {
  Button,
  Card,
  Disclosure,
  DisclosureContent,
  DisclosureSummary,
  Feedback,
  FieldLabel,
  SectionTitle,
  Surface,
  TextArea,
} from "./components";
import { requestOptions, toApiMessages, type PlaygroundParams } from "./playgroundSessions";
import { readChatCompletion, readChatCompletionStream, type PlaygroundUsage } from "./playgroundStream";
export const MAX_COMPARE_MODELS = 4;

interface CompareColumn {
  model: string;
  state: "running" | "done" | "error";
  content: string;
  reasoning: string;
  toolCalls: number;
  error: string;
  latencyMs?: number;
  firstTokenMs?: number;
  usage?: PlaygroundUsage;
}

/** The models a comparison runs: the selected model then the extra ones, unique, at most four. */
export function compareModels(primary: string, extra: string): string[] {
  const models = [primary, ...extra.split(/[\n,]/)].map((model) => model.trim()).filter(Boolean);
  return [...new Set(models)].slice(0, MAX_COMPARE_MODELS);
}

async function errorMessage(response: Response): Promise<string> {
  const body: unknown = await response.json().catch(() => null);
  const error = body && typeof body === "object" ? (body as { error?: unknown }).error : null;
  const message =
    error && typeof error === "object" ? (error as { message?: unknown }).message : typeof error === "string" ? error : null;
  return typeof message === "string" ? message : `Request failed (${response.status}).`;
}

interface ColumnRun {
  apiKey: string;
  model: string;
  body: Record<string, unknown>;
  stream: boolean;
  signal: AbortSignal;
  update: (patch: Partial<CompareColumn>) => void;
}

/** Run one comparison column, reporting progress, timing and the outcome. */
async function runCompareColumn({ apiKey, model, body, stream, signal, update }: ColumnRun) {
  const started = performance.now();
  const timing: { firstTokenMs?: number } = {};
  try {
    const response = await fetch("/v1/chat/completions", {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${apiKey.trim()}` },
      body: JSON.stringify({ ...body, model }),
      signal,
    });
    if (!response.ok) throw new Error(await errorMessage(response));
    const completion = stream
      ? await readChatCompletionStream(response, (partial) => {
          timing.firstTokenMs ??= Math.round(performance.now() - started);
          update({ content: partial.content, reasoning: partial.reasoning, firstTokenMs: timing.firstTokenMs });
        })
      : readChatCompletion(await response.json().catch(() => null));
    update({
      state: "done",
      content: completion.content,
      reasoning: completion.reasoning,
      toolCalls: completion.toolCalls.length,
      usage: completion.usage,
      latencyMs: Math.round(performance.now() - started),
      firstTokenMs: timing.firstTokenMs,
    });
  } catch (cause) {
    update({
      state: "error",
      error: signal.aborted ? "Request cancelled." : cause instanceof Error ? cause.message : "Request failed.",
      latencyMs: Math.round(performance.now() - started),
    });
  }
}

export default function PlaygroundCompare({
  apiKey,
  primaryModel,
  system,
  params,
  stream,
}: {
  apiKey: string;
  primaryModel: string;
  system: string;
  params: PlaygroundParams;
  stream: boolean;
}) {
  const [extra, setExtra] = useState("");
  const [prompt, setPrompt] = useState("");
  const [columns, setColumns] = useState<CompareColumn[]>([]);
  const [error, setError] = useState("");
  const controller = useRef<AbortController | null>(null);
  const running = columns.some((column) => column.state === "running");
  const models = compareModels(primaryModel, extra);

  useEffect(() => () => controller.current?.abort(), []);

  function update(index: number, patch: Partial<CompareColumn>) {
    setColumns((current) => current.map((column, at) => (at === index ? { ...column, ...patch } : column)));
  }

  function run() {
    if (running || !apiKey.trim() || !prompt.trim() || models.length < 2) return;
    const options = requestOptions(params);
    if ("error" in options) {
      setError(options.error);
      return;
    }
    setError("");
    const next = new AbortController();
    controller.current = next;
    const body = {
      ...options.options,
      stream,
      messages: toApiMessages(system, [{ role: "user", content: prompt.trim() }]),
    };
    setColumns(
      models.map((model) => ({ model, state: "running", content: "", reasoning: "", toolCalls: 0, error: "" }))
    );
    models.forEach(
      (model, index) =>
        void runCompareColumn({
          apiKey,
          model,
          body,
          stream,
          signal: next.signal,
          update: (patch) => update(index, patch),
        })
    );
  }

  return (
    <Card title="Compare models" subtitle="Send one prompt to up to four models at once and compare answers, latency and tokens.">
      <div className="grid gap-4 md:grid-cols-2">
        <FieldLabel className="block text-sm">
          Additional models
          <TextArea
            rows={3}
            disabled={running}
            value={extra}
            placeholder="One per line, compared with the model selected above"
            onChange={(event) => setExtra(event.target.value)}
          />
        </FieldLabel>
        <FieldLabel className="block text-sm">
          Prompt to compare
          <TextArea rows={3} disabled={running} value={prompt} onChange={(event) => setPrompt(event.target.value)} />
        </FieldLabel>
      </div>
      <p className="mt-2 text-xs text-ink-muted">
        {models.length < 2 ? "Choose at least two models." : `Comparing ${models.join(", ")}.`} The system prompt and parameters above apply to every model.
      </p>
      <div className="mt-3 flex gap-2">
        <Button disabled={running || !apiKey.trim() || !prompt.trim() || models.length < 2} onClick={run}>
          Run comparison
        </Button>
        {running && (
          <Button variant="outline" onClick={() => controller.current?.abort()}>
            Cancel comparison
          </Button>
        )}
      </div>
      {error && (
        <Feedback as="p" role="alert" className="mt-3">
          {error}
        </Feedback>
      )}
      {columns.length > 0 && (
        <div className="mt-4 grid gap-3 lg:grid-cols-2">
          {columns.map((column) => (
            <Surface as="article" key={column.model} className="p-3" aria-label={`Answer from ${column.model}`}>
              <header className="flex flex-wrap items-baseline justify-between gap-2">
                <SectionTitle as="h4" className="font-mono">{column.model}</SectionTitle>
                <span className="text-xs text-ink-muted">
                  {column.state === "running"
                    ? "Running…"
                    : [
                        column.latencyMs !== undefined ? `${column.latencyMs} ms` : "",
                        column.firstTokenMs !== undefined ? `first token ${column.firstTokenMs} ms` : "",
                        column.usage?.promptTokens !== undefined ? `${column.usage.promptTokens} in` : "",
                        column.usage?.completionTokens !== undefined ? `${column.usage.completionTokens} out` : "",
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                </span>
              </header>
              {column.reasoning && (
                <Disclosure className="mt-2 text-sm">
                  <DisclosureSummary className="text-ink-muted">Reasoning</DisclosureSummary>
                    <DisclosureContent><p className="mt-1 whitespace-pre-wrap break-words text-ink-muted">{column.reasoning}</p>
                    </DisclosureContent>
                  </Disclosure>
              )}
              {column.error ? (
                <p className="mt-2 text-sm text-feedback-danger-foreground">{column.error}</p>
              ) : (
                <p className="mt-2 whitespace-pre-wrap break-words text-sm">{column.content}</p>
              )}
              {column.toolCalls > 0 && (
                <p className="mt-2 text-xs text-ink-muted">Asked for {column.toolCalls} tool call(s).</p>
              )}
            </Surface>
          ))}
        </div>
      )}
    </Card>
  );
}
