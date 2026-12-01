import { describe, expect, it } from "vitest";
import { exampleBody, pairId, pairLabel } from "../../../rust-dashboard/Translator";

describe("Rust translator page", () => {
  it("labels the daemon's translation pairs", () => {
    const pair = {
      kind: "request" as const,
      from: "openai",
      to: "claude",
      description: "Chat Completions request to the Anthropic Messages request",
      needs_model: true,
    };
    expect(pairId(pair)).toBe("request:openai:claude");
    expect(pairLabel(pair)).toBe("Request: OpenAI Chat Completions → Anthropic Messages");
    expect(pairLabel({ ...pair, kind: "response", from: "claude", to: "other" })).toBe(
      "Response: Anthropic Messages → other"
    );
  });

  it("starts each source protocol from a body its translator accepts", () => {
    expect(JSON.parse(exampleBody({ kind: "request", from: "openai" }))).toMatchObject({
      messages: [{ role: "system" }, { role: "user" }],
    });
    expect(JSON.parse(exampleBody({ kind: "response", from: "claude" }))).toMatchObject({
      id: "msg_01",
      stop_reason: "tool_use",
      usage: { input_tokens: 42, output_tokens: 12 },
    });
  });
});
