import { useEffect, useState } from "react";
import { rustManagementJson } from "./api/browserClient";
import {
  Button,
  Card,
  EmptyState,
  Feedback,
  FieldLabel,
  Link,
  LoadingStatus,
  PageTitle,
  SelectField,
  TextInput,
} from "./components";

type Operation = {
  method: string;
  path: string;
  tags: string[];
  summary: string;
  description: string;
  parameters: { name?: string; in?: string; required?: boolean }[];
  responses: string[];
  requestTemplate?: unknown;
  exampleBody: unknown;
};

function readOperations(data: unknown): Operation[] {
  const rows = (data as { endpoints?: unknown } | null)?.endpoints;
  if (
    !Array.isArray(rows) ||
    !rows.every(
      (row) =>
        row &&
        typeof row.path === "string" &&
        row.path.startsWith("/v1/") &&
        typeof row.method === "string" &&
        Array.isArray(row.tags) &&
        Array.isArray(row.parameters) &&
        Array.isArray(row.responses)
    )
  )
    throw new Error("Invalid API catalog");
  return rows;
}

function OperationDetails({ row }: { row: Operation }) {
  const [message, setMessage] = useState("");
  const origin =
    row.path === "/v1/ws" ? window.location.origin.replace(/^http/, "ws") : window.location.origin;
  const url = origin + row.path;
  const sample = row.requestTemplate ?? row.exampleBody;
  const body =
    sample && typeof sample === "object" && Object.keys(sample).length
      ? JSON.stringify(sample, null, 2)
      : "";
  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      setMessage("Copied to clipboard.");
    } catch {
      setMessage("Select the text and copy it manually.");
    }
  }
  return (
    <Card
      title={row.method + " " + row.path}
      subtitle={row.summary}
      className="min-w-0 break-words [overflow-wrap:anywhere]"
    >
      <div className="flex min-w-0 flex-col gap-4">
        <div className="flex flex-wrap items-center gap-2">
          <code className="min-w-0 flex-1 break-all">{url}</code>
          <Button variant="secondary" size="sm" onClick={() => void copy(url)}>
            Copy URL
          </Button>
        </div>
        {row.description && (
          <div className="space-y-1">
            <strong>OpenAPI reference</strong>
            <p className="whitespace-pre-line text-sm">{row.description}</p>
          </div>
        )}
        {row.parameters.some((p) => p.name) && (
          <div>
            <strong>Parameters</strong>
            <ul>
              {row.parameters
                .filter((p) => p.name)
                .map((p) => (
                  <li key={p.in + "/" + p.name}>
                    <code>{p.name}</code> · {p.in}
                    {p.required && " · required"}
                  </li>
                ))}
            </ul>
          </div>
        )}
        {body && (
          <>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <strong>{row.requestTemplate ? "Request template" : "Schema example"}</strong>
              <Button size="sm" variant="secondary" onClick={() => void copy(body)}>
                Copy JSON
              </Button>
            </div>
            <pre className="overflow-auto rounded border border-elevation-base-border bg-background p-3 text-sm">
              <code>{body}</code>
            </pre>
            <p className="text-sm text-ink-muted">
              Use a model available on this router. Replace placeholders before sending.
            </p>
          </>
        )}
        {row.responses.length > 0 && (
          <p className="text-sm">Documented responses · {row.responses.join(", ")}</p>
        )}
        {message && <p role="status">{message}</p>}
        <Link href="/dashboard/playground">Open Playground</Link>
      </div>
    </Card>
  );
}

export default function ApiEndpoints() {
  const [rows, setRows] = useState<Operation[] | null>(null);
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [method, setMethod] = useState("");
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<string>("POST /v1/chat/completions");
  useEffect(() => {
    const controller = new AbortController();
    rustManagementJson("/api/openapi/spec", { signal: controller.signal })
      .then(readOperations)
      .then((result) => {
        if (!controller.signal.aborted) setRows(result);
      })
      .catch(() => {
        if (!controller.signal.aborted) setError("Could not load the API catalog.");
      });
    return () => controller.abort();
  }, [retry]);

  const query = search.trim().toLowerCase();
  const matches = (rows ?? []).filter(
    (row) =>
      (!method || row.method === method) &&
      [row.method, row.path, row.summary, ...row.tags].join(" ").toLowerCase().includes(query)
  );
  const active = matches.find((row) => row.method + " " + row.path === selected) ?? matches[0];

  return (
    <section className="mx-auto flex w-full min-w-0 max-w-6xl flex-col gap-4 p-4 sm:p-6">
      <PageTitle>API endpoints</PageTitle>
      <p>
        Explore client routes registered in this build. Access depends on the API key, enabled
        features and providers.
      </p>
      {error ? (
        <Feedback role="alert">
          {error}{" "}
          <Button
            size="sm"
            onClick={() => {
              setError("");
              setRetry((v) => v + 1);
            }}
          >
            Retry
          </Button>
        </Feedback>
      ) : !rows ? (
        <LoadingStatus>Loading API catalog…</LoadingStatus>
      ) : (
        <>
          <div className="flex flex-wrap items-end gap-3">
            <FieldLabel className="min-w-0 flex-1">
              Search endpoints
              <TextInput type="search" value={search} onChange={(e) => setSearch(e.target.value)} />
            </FieldLabel>
            <FieldLabel>
              Method
              <SelectField value={method} onChange={(e) => setMethod(e.target.value)}>
                <option value="">All methods</option>
                {Array.from(new Set(rows.map((row) => row.method)))
                  .sort()
                  .map((m) => (
                    <option key={m}>{m}</option>
                  ))}
              </SelectField>
            </FieldLabel>
          </div>
          {!active ? (
            <EmptyState>No matching endpoints.</EmptyState>
          ) : (
            <div className="grid min-w-0 items-start gap-4 lg:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
              <Card title={matches.length + " operations"} className="min-w-0">
                <div className="flex max-h-64 flex-col gap-1 overflow-y-auto lg:max-h-[65vh]">
                  {matches.map((row) => {
                    const id = row.method + " " + row.path;
                    return (
                      <Button
                        key={id}
                        variant={active === row ? "secondary" : "ghost"}
                        aria-pressed={active === row}
                        className="h-auto justify-start whitespace-normal py-2 text-left"
                        onClick={() => setSelected(id)}
                      >
                        <span className="break-all">{id}</span>
                      </Button>
                    );
                  })}
                </div>
              </Card>
              <OperationDetails key={active.method + active.path} row={active} />
            </div>
          )}
        </>
      )}
    </section>
  );
}
