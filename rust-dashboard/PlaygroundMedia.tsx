import { useEffect, useRef, useState, type FormEvent } from "react";
import { Button, Card } from "./components";

export type MediaKind = "image" | "speech" | "transcription" | "embeddings";

const inputClass = "w-full rounded border border-border bg-surface px-3 py-2 text-text-main";
const MAX_AUDIO_BYTES = 25 * 1024 * 1024;

const mediaCopy: Record<MediaKind, { title: string; subtitle: string; endpoint: string }> = {
  image: {
    title: "Image generation",
    subtitle: "Generate an image through the gateway's image endpoint.",
    endpoint: "/v1/images/generations",
  },
  speech: {
    title: "Text to speech",
    subtitle: "Turn text into audio through the gateway's speech endpoint.",
    endpoint: "/v1/audio/speech",
  },
  transcription: {
    title: "Speech to text",
    subtitle: "Transcribe an audio file through the gateway's transcription endpoint.",
    endpoint: "/v1/audio/transcriptions",
  },
  embeddings: {
    title: "Embeddings",
    subtitle: "Embed text through the gateway's embeddings endpoint.",
    endpoint: "/v1/embeddings",
  },
};

export interface MediaResult {
  images?: string[];
  audioUrl?: string;
  text?: string;
  embeddings?: { dimensions: number; preview: number[] }[];
  usage?: string;
}

/** The images an image generation answer carries, as displayable URLs. */
export function imageUrls(body: unknown): string[] {
  const data = body && typeof body === "object" ? (body as { data?: unknown }).data : null;
  if (!Array.isArray(data)) return [];
  return data.flatMap((item: unknown) => {
    if (!item || typeof item !== "object") return [];
    const image = item as { url?: unknown; b64_json?: unknown };
    if (typeof image.b64_json === "string" && image.b64_json) return [`data:image/png;base64,${image.b64_json}`];
    if (typeof image.url === "string" && /^(https:|data:image\/)/.test(image.url)) return [image.url];
    return [];
  });
}

/** Dimensions and the first values of each embedding in an embeddings answer. */
export function embeddingSummaries(body: unknown): { dimensions: number; preview: number[] }[] {
  const data = body && typeof body === "object" ? (body as { data?: unknown }).data : null;
  if (!Array.isArray(data)) return [];
  return data.flatMap((item: unknown) => {
    const embedding = item && typeof item === "object" ? (item as { embedding?: unknown }).embedding : null;
    if (!Array.isArray(embedding)) return [];
    const values = embedding.filter((value): value is number => typeof value === "number");
    return [{ dimensions: values.length, preview: values.slice(0, 8) }];
  });
}

async function failure(response: Response): Promise<Error> {
  const body: unknown = await response.json().catch(() => null);
  const error = body && typeof body === "object" ? (body as { error?: unknown }).error : null;
  const message =
    error && typeof error === "object" ? (error as { message?: unknown }).message : typeof error === "string" ? error : null;
  return new Error(typeof message === "string" ? message : `Request failed (${response.status}).`);
}

export default function PlaygroundMedia({ kind, apiKey, model }: { kind: MediaKind; apiKey: string; model: string }) {
  const copy = mediaCopy[kind];
  const [input, setInput] = useState("");
  const [size, setSize] = useState("1024x1024");
  const [voice, setVoice] = useState("alloy");
  const [file, setFile] = useState<File | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [result, setResult] = useState<MediaResult | null>(null);
  const audioUrl = useRef<string | null>(null);
  const request = useRef<AbortController | null>(null);

  useEffect(
    () => () => {
      request.current?.abort();
      if (audioUrl.current) URL.revokeObjectURL(audioUrl.current);
    },
    []
  );

  function releaseAudio() {
    if (audioUrl.current) URL.revokeObjectURL(audioUrl.current);
    audioUrl.current = null;
  }

  async function call(signal: AbortSignal): Promise<MediaResult> {
    const authorization = { Authorization: `Bearer ${apiKey.trim()}` };
    if (kind === "transcription") {
      if (!file) throw new Error("Choose an audio file.");
      const form = new FormData();
      form.set("model", model.trim());
      form.set("file", file);
      const response = await fetch(copy.endpoint, { method: "POST", headers: authorization, body: form, signal });
      if (!response.ok) throw await failure(response);
      const body: unknown = await response.json().catch(() => null);
      const text = body && typeof body === "object" ? (body as { text?: unknown }).text : null;
      if (typeof text !== "string") throw new Error("The response did not contain a transcript.");
      return { text };
    }
    const payload =
      kind === "image"
        ? { model: model.trim(), prompt: input.trim(), n: 1, size }
        : kind === "speech"
          ? { model: model.trim(), input: input.trim(), voice }
          : { model: model.trim(), input: input.split(/\n{2,}/).map((part) => part.trim()).filter(Boolean) };
    const response = await fetch(copy.endpoint, {
      method: "POST",
      headers: { ...authorization, "Content-Type": "application/json" },
      body: JSON.stringify(payload),
      signal,
    });
    if (!response.ok) throw await failure(response);
    if (kind === "speech") {
      const blob = await response.blob();
      if (!blob.size) throw new Error("The response did not contain audio.");
      releaseAudio();
      audioUrl.current = URL.createObjectURL(blob);
      return { audioUrl: audioUrl.current };
    }
    const body: unknown = await response.json().catch(() => null);
    if (kind === "image") {
      const images = imageUrls(body);
      if (!images.length) throw new Error("The response did not contain an image.");
      return { images };
    }
    const embeddings = embeddingSummaries(body);
    if (!embeddings.length) throw new Error("The response did not contain embeddings.");
    const usage = body && typeof body === "object" ? (body as { usage?: { prompt_tokens?: unknown } }).usage : undefined;
    return {
      embeddings,
      usage: typeof usage?.prompt_tokens === "number" ? `${usage.prompt_tokens} input tokens` : undefined,
    };
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || !apiKey.trim() || !model.trim()) return;
    const controller = new AbortController();
    request.current = controller;
    setBusy(true);
    setError("");
    setResult(null);
    try {
      setResult(await call(controller.signal));
    } catch (cause) {
      setError(controller.signal.aborted ? "Request cancelled." : cause instanceof Error ? cause.message : "Request failed.");
    } finally {
      if (request.current === controller) request.current = null;
      setBusy(false);
    }
  }

  const ready =
    apiKey.trim() && model.trim() && (kind === "transcription" ? file !== null : input.trim().length > 0);

  return (
    <Card title={copy.title} subtitle={`${copy.subtitle} Uses the API key and model selected above.`}>
      <form className="space-y-3" onSubmit={(event) => void submit(event)}>
        {kind === "transcription" ? (
          <label className="block text-sm">
            Audio file
            <input
              className={inputClass}
              type="file"
              accept="audio/*,video/webm"
              disabled={busy}
              onChange={(event) => {
                const chosen = event.target.files?.[0] ?? null;
                if (chosen && chosen.size > MAX_AUDIO_BYTES) {
                  setError("Audio files are limited to 25 MiB.");
                  setFile(null);
                  return;
                }
                setError("");
                setFile(chosen);
              }}
            />
          </label>
        ) : (
          <label className="block text-sm">
            {kind === "image" ? "Image prompt" : kind === "speech" ? "Text to speak" : "Text to embed"}
            <textarea className={inputClass} rows={4} disabled={busy} value={input} onChange={(event) => setInput(event.target.value)} />
            {kind === "embeddings" && (
              <span className="mt-1 block text-xs text-text-muted">Separate inputs with a blank line to embed several at once.</span>
            )}
          </label>
        )}
        {kind === "image" && (
          <label className="block text-sm">
            Image size
            <select className={inputClass} disabled={busy} value={size} onChange={(event) => setSize(event.target.value)}>
              {["1024x1024", "1024x1536", "1536x1024", "512x512", "256x256"].map((value) => (
                <option key={value} value={value}>
                  {value}
                </option>
              ))}
            </select>
          </label>
        )}
        {kind === "speech" && (
          <label className="block text-sm">
            Voice
            <input className={inputClass} disabled={busy} value={voice} onChange={(event) => setVoice(event.target.value)} />
          </label>
        )}
        <div className="flex gap-2">
          <Button type="submit" disabled={busy || !ready}>
            {kind === "image" ? "Generate image" : kind === "speech" ? "Generate speech" : kind === "transcription" ? "Transcribe" : "Create embeddings"}
          </Button>
          {busy && (
            <Button variant="outline" onClick={() => request.current?.abort()}>
              Cancel
            </Button>
          )}
        </div>
      </form>
      {error && (
        <p role="alert" className="mt-3 text-sm text-error">
          {error}
        </p>
      )}
      {result?.images && (
        <div className="mt-4 grid gap-3 md:grid-cols-2">
          {result.images.map((url, index) => (
            <a key={index} href={url} target="_blank" rel="noreferrer">
              <img src={url} alt={`Generated image ${index + 1}`} className="w-full rounded border border-border" />
            </a>
          ))}
        </div>
      )}
      {result?.audioUrl && <audio className="mt-4 w-full" controls src={result.audioUrl} />}
      {result?.text !== undefined && (
        <p className="mt-4 whitespace-pre-wrap break-words rounded border border-border p-3 text-sm">{result.text}</p>
      )}
      {result?.embeddings && (
        <ul className="mt-4 space-y-2 text-sm">
          {result.embeddings.map((embedding, index) => (
            <li key={index} className="rounded border border-border p-3">
              <strong>Input {index + 1}</strong>: {embedding.dimensions} dimensions
              <span className="mt-1 block font-mono text-xs text-text-muted">
                [{embedding.preview.map((value) => value.toFixed(4)).join(", ")}
                {embedding.dimensions > embedding.preview.length ? ", …" : ""}]
              </span>
            </li>
          ))}
          {result.usage && <li className="text-xs text-text-muted">{result.usage}</li>}
        </ul>
      )}
    </Card>
  );
}
