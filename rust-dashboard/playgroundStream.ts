/** One tool call an assistant turn asked for (OpenAI Chat Completions shape). */
export interface PlaygroundToolCall {
  id: string;
  name: string;
  arguments: string;
}

export interface PlaygroundUsage {
  promptTokens?: number;
  completionTokens?: number;
  totalTokens?: number;
}

/** The assistant turn a chat completion produced, streamed or not. */
export interface PlaygroundCompletion {
  content: string;
  reasoning: string;
  toolCalls: PlaygroundToolCall[];
  usage?: PlaygroundUsage;
  finishReason?: string;
}

function readUsage(value: unknown): PlaygroundUsage | undefined {
  if (!value || typeof value !== "object") return undefined;
  const usage = value as Record<string, unknown>;
  const number = (key: string) => (typeof usage[key] === "number" ? (usage[key] as number) : undefined);
  const result: PlaygroundUsage = {
    promptTokens: number("prompt_tokens") ?? number("input_tokens"),
    completionTokens: number("completion_tokens") ?? number("output_tokens"),
    totalTokens: number("total_tokens"),
  };
  return Object.values(result).some((item) => item !== undefined) ? result : undefined;
}

function readToolCalls(value: unknown): PlaygroundToolCall[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item: unknown) => {
    if (!item || typeof item !== "object") return [];
    const call = item as { id?: unknown; function?: { name?: unknown; arguments?: unknown } };
    return [
      {
        id: typeof call.id === "string" ? call.id : "",
        name: typeof call.function?.name === "string" ? call.function.name : "",
        arguments: typeof call.function?.arguments === "string" ? call.function.arguments : "",
      },
    ];
  });
}

function upstreamError(value: { error?: unknown }): Error {
  const error = value.error;
  const message =
    error && typeof error === "object" && typeof (error as { message?: unknown }).message === "string"
      ? (error as { message: string }).message
      : typeof error === "string"
        ? error
        : "The response stream failed.";
  return new Error(message);
}

/** Read a non-streaming chat completion body. */
export function readChatCompletion(body: unknown): PlaygroundCompletion {
  if (!body || typeof body !== "object") throw new Error("The response did not contain a completion.");
  const value = body as { error?: unknown; choices?: unknown; usage?: unknown };
  if (value.error) throw upstreamError(value);
  const choice = Array.isArray(value.choices) ? (value.choices[0] as Record<string, unknown> | undefined) : undefined;
  const message = choice?.message && typeof choice.message === "object" ? (choice.message as Record<string, unknown>) : {};
  const content = typeof message.content === "string" ? message.content : "";
  const reasoning =
    typeof message.reasoning_content === "string"
      ? message.reasoning_content
      : typeof message.reasoning === "string"
        ? message.reasoning
        : "";
  const toolCalls = readToolCalls(message.tool_calls);
  if (!content && toolCalls.length === 0 && typeof message.content !== "string") {
    throw new Error("The response did not contain text.");
  }
  return {
    content,
    reasoning,
    toolCalls,
    usage: readUsage(value.usage),
    finishReason: typeof choice?.finish_reason === "string" ? choice.finish_reason : undefined,
  };
}

/**
 * Read an OpenAI-compatible SSE chat stream, reporting the growing turn after
 * each frame. Interrupted streams (no `[DONE]`) and upstream errors reject.
 */
export async function readChatCompletionStream(
  response: Response,
  onUpdate: (completion: PlaygroundCompletion) => void
): Promise<PlaygroundCompletion> {
  if (!response.body) throw new Error("The response stream is unavailable.");
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  const completion: PlaygroundCompletion = { content: "", reasoning: "", toolCalls: [] };
  const calls = new Map<number, PlaygroundToolCall>();
  let buffer = "";
  let done = false;
  const processEvent = (event: string) => {
    const data = event
      .split(/\r?\n/)
      .filter((line) => line.startsWith("data:"))
      .map((line) => line.slice(5).replace(/^ /, ""))
      .join("\n");
    if (!data) return;
    if (data === "[DONE]") {
      done = true;
      return;
    }
    let parsed: {
      error?: unknown;
      usage?: unknown;
      choices?: Array<{
        finish_reason?: unknown;
        delta?: {
          content?: unknown;
          reasoning_content?: unknown;
          reasoning?: unknown;
          tool_calls?: Array<{ index?: unknown; id?: unknown; function?: { name?: unknown; arguments?: unknown } }>;
        };
      }>;
    };
    try {
      parsed = JSON.parse(data);
    } catch {
      throw new Error("The response stream contained invalid data.");
    }
    if (parsed.error) throw upstreamError(parsed);
    let changed = false;
    const usage = readUsage(parsed.usage);
    if (usage) {
      completion.usage = usage;
      changed = true;
    }
    const choice = parsed.choices?.[0];
    const delta = choice?.delta;
    if (typeof choice?.finish_reason === "string") completion.finishReason = choice.finish_reason;
    if (typeof delta?.content === "string" && delta.content) {
      completion.content += delta.content;
      changed = true;
    }
    const reasoning =
      typeof delta?.reasoning_content === "string" ? delta.reasoning_content : delta?.reasoning;
    if (typeof reasoning === "string" && reasoning) {
      completion.reasoning += reasoning;
      changed = true;
    }
    for (const part of delta?.tool_calls ?? []) {
      const index = typeof part.index === "number" ? part.index : calls.size;
      const call = calls.get(index) ?? { id: "", name: "", arguments: "" };
      if (typeof part.id === "string" && part.id) call.id = part.id;
      if (typeof part.function?.name === "string") call.name += part.function.name;
      if (typeof part.function?.arguments === "string") call.arguments += part.function.arguments;
      calls.set(index, call);
      completion.toolCalls = [...calls.entries()].sort(([a], [b]) => a - b).map(([, value]) => ({ ...value }));
      changed = true;
    }
    if (changed) onUpdate({ ...completion, toolCalls: [...completion.toolCalls] });
  };
  try {
    while (!done) {
      const chunk = await reader.read();
      buffer += decoder.decode(chunk.value, { stream: !chunk.done });
      let separator: RegExpExecArray | null;
      while ((separator = /\r?\n\r?\n/.exec(buffer))) {
        processEvent(buffer.slice(0, separator.index));
        buffer = buffer.slice(separator.index + separator[0].length);
        if (done) break;
      }
      if (chunk.done) {
        if (buffer.trim()) processEvent(buffer);
        break;
      }
    }
    if (!done) throw new Error("The response stream ended unexpectedly.");
    return completion;
  } finally {
    if (done) await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

/** The text-only reader the playground started with: reports the growing text. */
export async function readChatStream(response: Response, onText: (text: string) => void): Promise<string> {
  let last = "";
  const completion = await readChatCompletionStream(response, (update) => {
    if (update.content !== last) {
      last = update.content;
      onText(update.content);
    }
  });
  return completion.content;
}
