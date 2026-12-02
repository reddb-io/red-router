import { describe, expect, it, vi } from "vitest";
import {
  composeUserContent,
  pendingToolCalls,
  playgroundModeFromPath,
} from "../../../rust-dashboard/Playground";
import { compareModels } from "../../../rust-dashboard/PlaygroundCompare";
import { embeddingSummaries, imageUrls } from "../../../rust-dashboard/PlaygroundMedia";
import {
  fitSessions,
  loadSessions,
  requestOptions,
  saveSessions,
  sessionTitle,
  toApiMessages,
  upsertSession,
  defaultParams,
  SESSIONS_KEY,
  type PlaygroundSession,
  type StorageLike,
} from "../../../rust-dashboard/playgroundSessions";
import { readChatCompletion, readChatCompletionStream } from "../../../rust-dashboard/playgroundStream";

function stream(chunks: string[]): Response {
  const encoder = new TextEncoder();
  return new Response(
    new ReadableStream({
      start(controller) {
        for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
        controller.close();
      },
    })
  );
}

function memoryStorage(): StorageLike & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => void data.set(key, value),
    removeItem: (key) => void data.delete(key),
  };
}

function session(id: string, updatedAt: number, patch: Partial<PlaygroundSession> = {}): PlaygroundSession {
  return { id, title: "t", model: "m", createdAt: 1, updatedAt, messages: [], ...patch };
}

describe("playground chat stream with tools", () => {
  it("assembles streamed tool calls, reasoning and usage", async () => {
    const onUpdate = vi.fn();
    const response = stream([
      'data: {"choices":[{"delta":{"reasoning_content":"Think"}}]}\n\n',
      'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"get_","arguments":"{\\"ci"}}]}}]}\n\n',
      'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"weather","arguments":"ty\\":\\"Oslo\\"}"}}]},"finish_reason":"tool_calls"}]}\n\n',
      'data: {"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"total_tokens":17}}\n\n',
      "data: [DONE]\n\n",
    ]);
    const completion = await readChatCompletionStream(response, onUpdate);
    expect(completion).toEqual({
      content: "",
      reasoning: "Think",
      toolCalls: [{ id: "call_1", name: "get_weather", arguments: '{"city":"Oslo"}' }],
      usage: { promptTokens: 12, completionTokens: 5, totalTokens: 17 },
      finishReason: "tool_calls",
    });
    expect(onUpdate).toHaveBeenCalledTimes(4);
  });

  it("reads non-streaming completions and refuses empty or failed ones", () => {
    expect(
      readChatCompletion({
        choices: [
          {
            finish_reason: "tool_calls",
            message: { content: null, tool_calls: [{ id: "c", function: { name: "f", arguments: "{}" } }] },
          },
        ],
        usage: { input_tokens: 3, output_tokens: 4 },
      })
    ).toEqual({
      content: "",
      reasoning: "",
      toolCalls: [{ id: "c", name: "f", arguments: "{}" }],
      usage: { promptTokens: 3, completionTokens: 4, totalTokens: undefined },
      finishReason: "tool_calls",
    });
    expect(() => readChatCompletion({ choices: [{ message: {} }] })).toThrow("did not contain text");
    expect(() => readChatCompletion({ error: { message: "Quota exceeded" } })).toThrow("Quota exceeded");
  });
});

describe("playground request building", () => {
  it("sends images as content parts, tool turns and the system prompt", () => {
    expect(
      toApiMessages("Be brief", [
        { role: "user", content: "What is this?", images: ["data:image/png;base64,AA=="] },
        { role: "assistant", content: "", toolCalls: [{ id: "c1", name: "look", arguments: "{}" }] },
        { role: "tool", toolCallId: "c1", content: "a cat" },
        { role: "assistant", content: "A cat.", metrics: { model: "m", latencyMs: 5 } },
      ])
    ).toEqual([
      { role: "system", content: "Be brief" },
      {
        role: "user",
        content: [
          { type: "text", text: "What is this?" },
          { type: "image_url", image_url: { url: "data:image/png;base64,AA==" } },
        ],
      },
      {
        role: "assistant",
        content: null,
        tool_calls: [{ id: "c1", type: "function", function: { name: "look", arguments: "{}" } }],
      },
      { role: "tool", tool_call_id: "c1", content: "a cat" },
      { role: "assistant", content: "A cat." },
    ]);
    expect(toApiMessages(" ", [{ role: "user", content: "Hi" }])).toEqual([{ role: "user", content: "Hi" }]);
  });

  it("validates the parameter controls", () => {
    expect(requestOptions(defaultParams)).toEqual({ options: {} });
    expect(
      requestOptions({
        ...defaultParams,
        temperature: "0.4",
        topP: "1",
        maxTokens: "256",
        reasoningEffort: "low",
        tools: '[{"type":"function","function":{"name":"f"}}]',
        toolChoice: "required",
      })
    ).toEqual({
      options: {
        temperature: 0.4,
        top_p: 1,
        max_tokens: 256,
        reasoning_effort: "low",
        tools: [{ type: "function", function: { name: "f" } }],
        tool_choice: "required",
      },
    });
    expect(requestOptions({ ...defaultParams, temperature: "3" })).toEqual({
      error: "Temperature must be a number from 0 to 2.",
    });
    expect(requestOptions({ ...defaultParams, maxTokens: "1.5" })).toEqual({
      error: "Max tokens must be a whole number from 1 to 10000000.",
    });
    expect(requestOptions({ ...defaultParams, tools: "{" })).toEqual({ error: "Tools must be valid JSON." });
    expect(requestOptions({ ...defaultParams, tools: '[{"type":"x"}]' })).toHaveProperty("error");
  });

  it("appends text attachments and finds unanswered tool calls", () => {
    expect(composeUserContent(" Review ", [{ name: "a.ts", text: "let a = 1;" }])).toBe(
      "Review\n\nAttached file a.ts:\n```\nlet a = 1;\n```"
    );
    const calls = [{ id: "c", name: "f", arguments: "{}" }];
    expect(pendingToolCalls([{ role: "assistant", content: "", toolCalls: calls }])).toEqual(calls);
    expect(
      pendingToolCalls([
        { role: "assistant", content: "", toolCalls: calls },
        { role: "tool", toolCallId: "c", content: "ok" },
      ])
    ).toEqual([]);
  });

  it("compares the selected model with up to three others", () => {
    expect(compareModels("a", "b\n a ,c\nd\ne")).toEqual(["a", "b", "c", "d"]);
    expect(compareModels("", "")).toEqual([]);
  });
});

describe("playground sessions", () => {
  it("titles sessions from the first user message", () => {
    expect(sessionTitle([])).toBe("New chat");
    expect(sessionTitle([{ role: "user", content: "  Hello\n  there " }])).toBe("Hello there");
    expect(sessionTitle([{ role: "user", content: "x".repeat(80) }])).toHaveLength(48);
  });

  it("persists sessions newest first and drops invalid stored entries", () => {
    const storage = memoryStorage();
    const saved = saveSessions(storage, upsertSession([session("a", 1)], session("b", 2, { messages: [{ role: "user", content: "Hi" }] }), 5));
    expect(saved.map((item) => [item.id, item.title, item.updatedAt])).toEqual([
      ["b", "Hi", 5],
      ["a", "t", 1],
    ]);
    storage.setItem(SESSIONS_KEY, JSON.stringify([...saved, { id: 3 }, session("c", 9, { messages: [{ role: "x" }] as never })]));
    expect(loadSessions(storage).map((item) => item.id)).toEqual(["b", "a"]);
    storage.setItem(SESSIONS_KEY, "not json");
    expect(loadSessions(storage)).toEqual([]);
    saveSessions(storage, []);
    expect(storage.data.has(SESSIONS_KEY)).toBe(false);
  });

  it("strips images from the oldest sessions before dropping sessions", () => {
    const image = `data:image/png;base64,${"A".repeat(2_000)}`;
    const sessions = [
      session("new", 2, { messages: [{ role: "user", content: "n", images: [image] }] }),
      session("old", 1, { messages: [{ role: "user", content: "o", images: [image] }] }),
    ];
    const fitted = fitSessions(sessions, 3_000);
    expect(fitted.map((item) => item.id)).toEqual(["new", "old"]);
    expect(fitted[0].messages[0].images).toEqual([image]);
    expect(fitted[1].messages[0]).toEqual({ role: "user", content: "o\n[1 image(s) removed]", images: undefined });
    expect(fitSessions(sessions, 200).map((item) => item.id)).toEqual(["new"]);
  });
});

describe("playground media answers", () => {
  it("opens the media mode of a legacy media-providers link", () => {
    expect(playgroundModeFromPath("/dashboard/media-providers/image/openai")).toBe("image");
    expect(playgroundModeFromPath("/dashboard/media-providers/tts")).toBe("speech");
    expect(playgroundModeFromPath("/dashboard/media-providers/stt/groq")).toBe("transcription");
    expect(playgroundModeFromPath("/dashboard/media-providers/embedding")).toBe("embeddings");
    expect(playgroundModeFromPath("/dashboard/media-providers/video")).toBe("chat");
    expect(playgroundModeFromPath("/dashboard/playground")).toBe("chat");
  });

  it("reads generated images and embeddings", () => {
    expect(
      imageUrls({ data: [{ b64_json: "QUJD" }, { url: "https://cdn.example/x.png" }, { url: "javascript:alert(1)" }] })
    ).toEqual(["data:image/png;base64,QUJD", "https://cdn.example/x.png"]);
    expect(embeddingSummaries({ data: [{ embedding: [0.1, 0.2, 0.3] }, { embedding: "x" }] })).toEqual([
      { dimensions: 3, preview: [0.1, 0.2, 0.3] },
    ]);
  });
});
