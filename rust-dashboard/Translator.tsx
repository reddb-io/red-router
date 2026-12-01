import { useEffect, useState } from "react";
import { rustAdminFetch } from "./api/browserClient";
import { Button, Card } from "./components";

export interface TranslatorPair {
  kind: "request" | "response";
  from: string;
  to: string;
  description: string;
  needs_model: boolean;
}

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";

const protocolNames: Record<string, string> = {
  openai: "OpenAI Chat Completions",
  claude: "Anthropic Messages",
  responses: "OpenAI Responses",
  antigravity: "Antigravity (Cloud Code Gemini)",
};

export function pairId(pair: Pick<TranslatorPair, "kind" | "from" | "to">): string {
  return `${pair.kind}:${pair.from}:${pair.to}`;
}

export function pairLabel(pair: TranslatorPair): string {
  return `${pair.kind === "request" ? "Request" : "Response"}: ${protocolNames[pair.from] ?? pair.from} → ${protocolNames[pair.to] ?? pair.to}`;
}

const exampleChatRequest = {
  model: "my-combo",
  messages: [
    { role: "system", content: "You are concise." },
    { role: "user", content: "What is the weather in Oslo?" },
  ],
  max_tokens: 256,
  tools: [
    {
      type: "function",
      function: {
        name: "get_weather",
        description: "Get the current weather for a city.",
        parameters: { type: "object", properties: { city: { type: "string" } }, required: ["city"] },
      },
    },
  ],
};

const exampleClaudeResponse = {
  id: "msg_01",
  type: "message",
  role: "assistant",
  model: "claude-sonnet-4-5",
  content: [
    { type: "text", text: "Let me check." },
    { type: "tool_use", id: "toolu_01", name: "get_weather", input: { city: "Oslo" } },
  ],
  stop_reason: "tool_use",
  usage: { input_tokens: 42, output_tokens: 12 },
};

/** A starting body for a translation's source protocol. */
export function exampleBody(pair: Pick<TranslatorPair, "kind" | "from">): string {
  const example = pair.kind === "response" && pair.from === "claude" ? exampleClaudeResponse : exampleChatRequest;
  return JSON.stringify(example, null, 2);
}

function readPairs(value: unknown): TranslatorPair[] {
  const pairs = value && typeof value === "object" ? (value as { pairs?: unknown }).pairs : null;
  if (!Array.isArray(pairs)) throw new Error("Invalid translator response.");
  return pairs.filter(
    (pair: unknown): pair is TranslatorPair =>
      !!pair &&
      typeof pair === "object" &&
      typeof (pair as TranslatorPair).kind === "string" &&
      typeof (pair as TranslatorPair).from === "string" &&
      typeof (pair as TranslatorPair).to === "string" &&
      typeof (pair as TranslatorPair).description === "string"
  );
}

async function adminJson(path: string, init?: RequestInit): Promise<unknown> {
  const response = await rustAdminFetch(path, init);
  const body: unknown = await response.json().catch(() => null);
  if (!response.ok) {
    const error = body && typeof body === "object" ? (body as { error?: unknown }).error : null;
    const message =
      error && typeof error === "object" ? (error as { message?: unknown }).message : typeof error === "string" ? error : null;
    throw new Error(typeof message === "string" ? message : `Request failed (${response.status}).`);
  }
  return body;
}

export default function Translator() {
  const [pairs, setPairs] = useState<TranslatorPair[] | null>(null);
  const [selected, setSelected] = useState("");
  const [model, setModel] = useState("");
  const [input, setInput] = useState("");
  const [output, setOutput] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  useEffect(() => {
    let active = true;
    adminJson("/api/admin/translator")
      .then((body) => {
        if (!active) return;
        const loaded = readPairs(body);
        setPairs(loaded);
        if (loaded[0]) {
          setSelected(pairId(loaded[0]));
          setInput(exampleBody(loaded[0]));
        }
      })
      .catch((cause) => {
        if (active) setError(cause instanceof Error ? cause.message : "Could not load the translator.");
      });
    return () => {
      active = false;
    };
  }, []);

  const pair = pairs?.find((candidate) => pairId(candidate) === selected) ?? null;

  function choose(id: string) {
    const next = pairs?.find((candidate) => pairId(candidate) === id);
    setSelected(id);
    setOutput("");
    setError("");
    if (next && pair && (next.kind !== pair.kind || next.from !== pair.from)) setInput(exampleBody(next));
  }

  async function translate() {
    if (!pair || busy) return;
    let body: unknown;
    try {
      body = JSON.parse(input);
    } catch {
      setError("The source body is not valid JSON.");
      return;
    }
    setBusy(true);
    setError("");
    setNotice("");
    setOutput("");
    try {
      const result = await adminJson("/api/admin/translator/translate", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          kind: pair.kind,
          from: pair.from,
          to: pair.to,
          ...(model.trim() ? { model: model.trim() } : {}),
          body,
        }),
      });
      const translated = result && typeof result === "object" ? (result as { body?: unknown }).body : undefined;
      setOutput(JSON.stringify(translated ?? null, null, 2));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Translation failed.");
    } finally {
      setBusy(false);
    }
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(output);
      setNotice("Copied.");
    } catch {
      setNotice("Copy is unavailable in this browser.");
    }
  }

  return (
    <section className="space-y-6 p-6">
      <div>
        <h1 className="text-2xl font-semibold">Translator</h1>
        <p className="mt-1 text-sm text-text-muted">
          See how the gateway translates between protocols. The daemon runs the same translators its request path uses;
          nothing is sent to a provider or stored.
        </p>
      </div>
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
      {!pairs && !error && <p className="text-sm text-text-muted">Loading translations…</p>}
      {pairs && (
        <>
          <Card title="Translation">
            <div className="grid gap-4 md:grid-cols-2">
              <label className="block text-sm">
                Translation
                <select className={inputClass} value={selected} disabled={busy} onChange={(event) => choose(event.target.value)}>
                  {pairs.map((candidate) => (
                    <option key={pairId(candidate)} value={pairId(candidate)}>
                      {pairLabel(candidate)}
                    </option>
                  ))}
                </select>
              </label>
              <label className="block text-sm">
                Target model
                <input
                  className={inputClass}
                  disabled={busy}
                  value={model}
                  placeholder={pair?.needs_model ? "Required unless the body names a model" : "Optional"}
                  onChange={(event) => setModel(event.target.value)}
                />
              </label>
            </div>
            {pair && <p className="mt-2 text-sm text-text-muted">{pair.description}.</p>}
          </Card>
          <div className="grid gap-6 lg:grid-cols-2">
            <Card
              title={`Source (${protocolNames[pair?.from ?? ""] ?? pair?.from ?? ""})`}
              action={
                <Button variant="ghost" disabled={busy || !pair} onClick={() => pair && setInput(exampleBody(pair))}>
                  Load example
                </Button>
              }
            >
              <label className="sr-only" htmlFor="translator-source">
                Source body
              </label>
              <textarea
                id="translator-source"
                className={`${inputClass} font-mono text-xs`}
                rows={22}
                spellCheck={false}
                disabled={busy}
                value={input}
                onChange={(event) => setInput(event.target.value)}
              />
              <Button className="mt-3" disabled={busy || !pair || !input.trim()} onClick={() => void translate()}>
                Translate
              </Button>
            </Card>
            <Card
              title={`Result (${protocolNames[pair?.to ?? ""] ?? pair?.to ?? ""})`}
              action={
                <Button variant="ghost" disabled={!output} onClick={() => void copy()}>
                  Copy
                </Button>
              }
            >
              {output ? (
                <pre className="max-h-[34rem] overflow-auto whitespace-pre-wrap break-words rounded border border-border p-3 font-mono text-xs">
                  {output}
                </pre>
              ) : (
                <p className="text-sm text-text-muted">The translated body appears here.</p>
              )}
              {notice && <p className="mt-2 text-xs text-text-muted">{notice}</p>}
            </Card>
          </div>
        </>
      )}
    </section>
  );
}
